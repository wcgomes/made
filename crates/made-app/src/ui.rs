//! egui surfaces for the Calm Editor design.
//!
//! The terminal is the hero: the floating header, full-height explorer, and
//! mutually exclusive terminal/preview surfaces are deliberately quiet. There
//! is no routine status bar or integration banner and no persistent header
//! band: wordmark, tabs, and icon actions sit on the clear/native backdrop.
//! The full-height Explorer card uses the theme's in-app frosted-glass
//! approximation; the terminal is glass on its primary screen and opaque for
//! alternate-screen TUIs, while preview and picker cards stay opaque. All
//! display text is sanitized and every control keeps a visible focus state.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, RichText, Sense, Stroke, StrokeKind, Ui,
    UiBuilder,
};

use crate::app::{AppModel, WorkspaceId};
use crate::diagnostics::{DiagnosticsPill, DiagnosticsSnapshot};
use crate::explorer_view::{ExplorerPane, PreviewUiAction, PromptView};
use crate::git_discard_view::{
    armed_row_button, fade_row_glyph, row_button, row_button_reveal, Arming, RowButton,
};
use crate::integration_status::IntegrationStatus;
use crate::integrations::{rank_order, IntegrationList, IntegrationRef, Mark, Presentation};
use crate::sanitize::{sanitize_copy_text, sanitize_display};
use crate::session_map::{truncate_end, SessionActivity, SessionRow};
use crate::tab_mode::TabMode;
use crate::tab_strip::{GroupId, Slot, SlotKey, TabMember};
use crate::terminal_view::TerminalUiOutput;
use crate::theme::{self, Layout};
use crate::tooltip;
use crate::unsaved::{Choice, Intent};
use crate::updates::{UpdateAction, UpdatePanel};
use crate::window_chrome::ChromeLayout;
use crate::workbench::artifacts::above_turn_bar;
use crate::workbench::{LeftSurface, Workbench};
use crate::{APP_DESCRIPTION, APP_NAME, APP_VERSION};
use made_platform::{Clipboard, LogIssueSeverity, PlatformError};

// ── Status tone mapping ─────────────────────────────────────────────────────

fn status_tone(status: IntegrationStatus) -> (Color32, Color32, &'static str) {
    match status {
        IntegrationStatus::Connected => (theme::SUCCESS, theme::SUCCESS_TINT, "●"),
        IntegrationStatus::Inactive => (theme::TEXT_TERTIARY, theme::BG_ELEVATED, "○"),
        IntegrationStatus::Degraded => (theme::WARNING, theme::WARNING_TINT, "!"),
        IntegrationStatus::Unsupported => (theme::ERROR, theme::ERROR_TINT, "×"),
    }
}

/// Visible OpenCode pill label. Connected, including after a reconnect, paints
/// `ready` in the connected success tone. [`IntegrationStatus::label`] stays
/// the machine code `connected`.
fn opencode_pill_label(status: IntegrationStatus) -> &'static str {
    match status {
        IntegrationStatus::Connected => "ready",
        IntegrationStatus::Inactive
        | IntegrationStatus::Degraded
        | IntegrationStatus::Unsupported => status.label(),
    }
}

fn status_pill_ui(
    ui: &mut Ui,
    status: IntegrationStatus,
    reason: &str,
    layout: &Layout,
) -> egui::Response {
    let (tone, tint, symbol) = status_tone(status);
    paint_status_pill(
        ui,
        symbol,
        opencode_pill_label(status),
        tone,
        tint,
        reason,
        layout,
    )
}

fn integration_status_pill_ui(
    ui: &mut Ui,
    pill: DiagnosticsPill,
    sentence: &str,
    layout: &Layout,
) -> egui::Response {
    let (tone, tint, symbol) = match pill {
        DiagnosticsPill::Inactive => status_tone(IntegrationStatus::Inactive),
        DiagnosticsPill::Degraded => status_tone(IntegrationStatus::Degraded),
        // Ready uses the connected pill's success tone, not its label.
        DiagnosticsPill::Ready => status_tone(IntegrationStatus::Connected),
    };
    paint_status_pill(ui, symbol, pill.label(), tone, tint, sentence, layout)
}

fn paint_status_pill(
    ui: &mut Ui,
    symbol: &str,
    label: &str,
    tone: Color32,
    tint: Color32,
    reason: &str,
    layout: &Layout,
) -> egui::Response {
    let text = format!("{symbol} {label}");
    theme::pill(ui, &text, tone, tint, layout.status_pill_height)
        .on_hover_text(sanitize_display(reason, 400))
}

// ── Open workspace screen ───────────────────────────────────────────────────

/// The Open workspace screen: shown for `+`, `--picker`, last-tab close and
/// the smoke surface without a folder.
pub fn picker_ui(model: &mut AppModel, ui: &mut Ui) {
    let layout = Layout::for_window(ui.available_width(), ui.available_height());
    open_workspace_surface(model, ui, &layout);
}

/// Stable id for an Open workspace screen control.
pub fn picker_control_id(action: &str) -> egui::Id {
    egui::Id::unique(("made-picker-control", action))
}

/// The folder tree's single focusable container.
pub fn picker_list_id() -> egui::Id {
    egui::Id::unique("made-picker-list-focus")
}

/// Stable id for the editable address bar.
pub fn picker_path_id() -> egui::Id {
    egui::Id::unique("made-picker-path")
}

/// Stable id for one host button of the host bar.
pub fn open_workspace_host_id(host: crate::open_workspace::HostId) -> egui::Id {
    match host {
        crate::open_workspace::HostId::Local => egui::Id::unique("made-host-local"),
        crate::open_workspace::HostId::Ssh(id) => {
            egui::Id::unique(("made-host-ssh", authority_key(id)))
        }
    }
}

/// Stable id for the `+ Add host` button.
pub fn open_workspace_add_host_id() -> egui::Id {
    egui::Id::unique("made-host-add")
}

/// Stable id for the `Host actions` (⋯) button of an SSH host.
pub fn host_actions_id(id: made_remote::protocol::AuthorityId) -> egui::Id {
    egui::Id::unique(("made-host-actions", authority_key(id)))
}

/// Stable id for one item of the `Host actions` menu.
pub fn host_action_item_id(
    id: made_remote::protocol::AuthorityId,
    action: crate::ssh_servers::HostAction,
) -> egui::Id {
    egui::Id::unique(("made-host-action", authority_key(id), action.label()))
}

/// The Worktrees list's single focusable container.
pub fn worktree_list_id() -> egui::Id {
    egui::Id::unique("made-worktree-list")
}

/// Stable id for one launch button: `terminal` or the TUI's menu item id.
pub fn launch_button_id(kind: crate::open_workspace::LaunchKind) -> egui::Id {
    egui::Id::unique(("made-launch", launch_key(kind)))
}

fn launch_key(kind: crate::open_workspace::LaunchKind) -> &'static str {
    match kind {
        crate::open_workspace::LaunchKind::Terminal => "terminal",
        crate::open_workspace::LaunchKind::Tui(tui) => tui.descriptor().menu_item_id,
    }
}

/// Stable id for one field of the host form.
pub fn host_form_field_id(field: crate::ssh_servers::HostField) -> egui::Id {
    egui::Id::unique(("made-host-form", format!("{field:?}")))
}

/// The effective launch path shown on the launch bar.
pub fn picker_current_target(model: &AppModel) -> Option<String> {
    model
        .open_workspace()
        .and_then(crate::open_workspace::OpenWorkspace::effective_launch_path)
        .or_else(|| {
            model
                .launch()
                .picker()
                .map(|picker| picker.path_target().to_path_buf())
        })
        .map(|path| path.display().to_string())
}

/// The trash button of the Worktrees row at `index`.
pub fn worktree_trash_id(index: usize) -> egui::Id {
    egui::Id::unique(("made-worktree-trash", index))
}

/// A control of the deletion confirmation in a Worktrees row: `confirm` or
/// `cancel`.
pub fn worktree_confirm_id(action: &str) -> egui::Id {
    egui::Id::unique(("made-worktree-confirm", action))
}

/// Folder rows and Worktrees rows are this tall (the Explorer row height).
pub const OPEN_WORKSPACE_ROW_HEIGHT: f32 = 24.0;
/// Horizontal and vertical window margins of the Open workspace card: 48/32
/// at the wide layout, 16/12 compact.
pub fn open_workspace_card_margins(compact: bool) -> (f32, f32) {
    if compact {
        (16.0, 12.0)
    } else {
        (48.0, 32.0)
    }
}

enum ScreenCommand {
    Up,
    Refresh,
    Toggle(usize),
    SelectHost(crate::open_workspace::HostId),
    AddHost,
    EditHost(made_remote::protocol::AuthorityId),
    TestHost(made_remote::protocol::AuthorityId),
    RemoveHost(made_remote::protocol::AuthorityId),
    SelectWorktree(usize),
    AskDeleteWorktree(usize),
    AnswerDeleteWorktree(bool),
    ToggleNewWorktree,
    CloseNewWorktree,
    CreateWorktree,
    NewWorktreeName(String),
    NewWorktreeBase(crate::worktree::WorktreeBase),
    Launch(crate::open_workspace::LaunchKind),
    Navigate(String),
    Move(isize),
    Expand,
    Collapse,
    ToggleSelected,
    ShowSessions(bool),
    OpenSession(usize),
    AskDeleteSession(usize),
    AnswerDeleteSession(bool),
    SaveForm,
    CancelForm,
    Removal(bool),
    Prompt(bool),
    Consent(bool),
    ForgetHostKey,
    DismissReport,
    DismissFailure,
    DismissNotice(crate::app::ScreenNotice),
    Close,
}

/// Set for one frame when a text field used Escape itself.
fn field_escape_id() -> egui::Id {
    egui::Id::unique("made-field-escape")
}

fn address_draft_id() -> egui::Id {
    egui::Id::unique("made-address-draft")
}

fn host_menu_id(id: made_remote::protocol::AuthorityId) -> egui::Id {
    egui::Id::unique(("made-host-menu", authority_key(id)))
}

fn host_icon_glyph(host: crate::open_workspace::HostId) -> theme::IconGlyph {
    match host {
        crate::open_workspace::HostId::Local => theme::IconGlyph::Computer,
        crate::open_workspace::HostId::Ssh(_) => theme::IconGlyph::Servers,
    }
}

fn connection_text(state: &crate::open_workspace::ConnectionState) -> String {
    use crate::open_workspace::ConnectionState as C;
    match state {
        C::NotConnected => "Not connected".to_owned(),
        C::Connecting => "Connecting".to_owned(),
        C::Connected => "Connected".to_owned(),
        C::HostKeyApprovalNeeded => "Host key approval needed".to_owned(),
        C::AuthenticationCancelled => "Authentication cancelled".to_owned(),
        C::Failed(reason) => format!("Connection failed: {}", sanitize_display(reason, 200)),
    }
}

fn connection_glyph(state: &crate::open_workspace::ConnectionState) -> theme::HostStatusGlyph {
    use crate::open_workspace::ConnectionState as C;
    match state {
        C::NotConnected => theme::HostStatusGlyph::NotConnected,
        C::Connecting => theme::HostStatusGlyph::Connecting,
        C::Connected => theme::HostStatusGlyph::Connected,
        C::HostKeyApprovalNeeded => theme::HostStatusGlyph::ApprovalNeeded,
        C::AuthenticationCancelled => theme::HostStatusGlyph::Cancelled,
        C::Failed(_) => theme::HostStatusGlyph::Failed,
    }
}

/// Detection can still arrive only on Local or while connecting.
fn detection_pending(host: &crate::app::ScreenHost) -> bool {
    use crate::open_workspace::ConnectionState as C;
    matches!(
        host.connection,
        None | Some(C::Connecting | C::HostKeyApprovalNeeded | C::Connected)
    )
}

/// Accessible name of a host button: kind, full name, full address, connection
/// state and detection.
pub fn host_accessible_label(host: &crate::app::ScreenHost) -> String {
    let kind = match host.id {
        crate::open_workspace::HostId::Local => "Local computer",
        crate::open_workspace::HostId::Ssh(_) => "SSH host",
    };
    let mut label = format!(
        "{kind}: {}, {}",
        sanitize_display(&host.name, 128),
        sanitize_display(&host.address, 300)
    );
    if let Some(state) = &host.connection {
        label.push_str(&format!(" — {}", connection_text(state)));
    }
    match &host.detected {
        None if detection_pending(host) => label.push_str(" — detection pending"),
        None => {}
        Some(found) if !found.is_empty() => {
            let names: Vec<&str> = found.iter().map(|tui| tui.descriptor().label).collect();
            label.push_str(&format!(" — detected: {}", names.join(", ")));
        }
        Some(_) => {}
    }
    label
}

/// The tooltip of a host button: name, kind and address, connection, programs.
fn host_tooltip_ui(ui: &mut Ui, host: &crate::app::ScreenHost) {
    use crate::open_workspace::{ConnectionState as C, HostId};
    tooltip::begin(ui);
    tooltip::title(ui, &sanitize_display(&host.name, 128), |ui, icon| {
        let glyph = host_icon_glyph(host.id);
        theme::paint_icon(ui.painter(), icon, glyph, theme::TEXT_SECONDARY);
    });
    let kind = match host.id {
        HostId::Local => "Local computer",
        HostId::Ssh(_) => "SSH host",
    };
    let address = sanitize_display(&host.address, 300);
    tooltip::note(ui, &format!("{kind} · {address}"));
    if let Some(state) = &host.connection {
        let color = match state {
            C::NotConnected | C::AuthenticationCancelled => theme::TEXT_SECONDARY,
            C::Connecting => theme::INFO,
            C::Connected => theme::SUCCESS,
            C::HostKeyApprovalNeeded => theme::WARNING,
            C::Failed(_) => theme::ERROR,
        };
        tooltip::text(ui, &connection_text(state), color, |ui, icon| {
            let backdrop = ui.visuals().window_fill();
            let glyph = connection_glyph(state);
            ui.painter()
                .extend(theme::host_status_shapes(icon.center(), glyph, backdrop));
        });
    }
    match &host.detected {
        None if detection_pending(host) => tooltip::note(ui, "Looking for agents…"),
        None => {}
        Some(found) => {
            for tui in found {
                let program = tui.descriptor();
                tooltip::text(ui, program.label, theme::TEXT_SECONDARY, |ui, icon| {
                    tooltip::paint_mark(ui, icon, program.mark);
                });
            }
        }
    }
}

/// The changes behind the pills, on one line in their colors.
pub(crate) fn changes_tooltip_line(ui: &mut Ui, pills: &[(made_remote::git::PillKind, usize)]) {
    if pills.is_empty() {
        return;
    }
    let font = FontId::proportional(theme::BUTTON_SIZE);
    let mut runs = vec![tooltip::run("Changes: ", &font, theme::TEXT_TERTIARY)];
    for (index, (kind, count)) in pills.iter().enumerate() {
        if index > 0 {
            runs.push(tooltip::run(" · ", &font, theme::TEXT_TERTIARY));
        }
        let text = format!("{count} {}", kind.label());
        runs.push(tooltip::run(&text, &font, pill_dot_color(*kind)));
    }
    tooltip::line(ui, runs, |ui, icon| {
        let glyph = theme::IconGlyph::SourceControl;
        theme::paint_icon(ui.painter(), icon, glyph, theme::TEXT_SECONDARY);
    });
}

/// The tooltip of something that stands for a folder.
fn path_tooltip_ui(ui: &mut Ui, path: &str) {
    tooltip::begin(ui);
    tooltip::path(ui, path);
}

/// Colored dot of a change pill: the status color of its git group.
pub fn pill_dot_color(kind: made_remote::git::PillKind) -> Color32 {
    match kind {
        made_remote::git::PillKind::Conflicted => theme::ERROR,
        made_remote::git::PillKind::Staged => theme::INFO,
        made_remote::git::PillKind::Modified => theme::WARNING,
        made_remote::git::PillKind::Untracked => theme::SUCCESS,
    }
}

const PILL_HEIGHT: f32 = 18.0;
const PILL_GAP: f32 = 4.0;

fn pill_width(ui: &Ui, text: &str) -> f32 {
    let text = ui
        .painter()
        .layout_no_wrap(
            text.to_owned(),
            FontId::proportional(theme::SMALL_SIZE),
            theme::TEXT_SECONDARY,
        )
        .size()
        .x;
    6.0 + 6.0 + 5.0 + text + 7.0
}

fn pills_width(ui: &Ui, pills: &[(made_remote::git::PillKind, usize)]) -> f32 {
    pills
        .iter()
        .map(|(kind, count)| pill_width(ui, &format!("{count} {}", kind.label())))
        .sum::<f32>()
        + PILL_GAP * pills.len().saturating_sub(1) as f32
}

/// Paint change pills from `left` on the row centered at `center_y`.
fn paint_pills(
    ui: &Ui,
    left: f32,
    center_y: f32,
    pills: &[(made_remote::git::PillKind, usize)],
) -> f32 {
    let mut x = left;
    for (kind, count) in pills {
        let text = format!("{count} {}", kind.label());
        let width = pill_width(ui, &text);
        let rect = egui::Rect::from_min_size(
            egui::pos2(x, center_y - PILL_HEIGHT / 2.0),
            egui::vec2(width, PILL_HEIGHT),
        );
        ui.painter().rect(
            rect,
            CornerRadius::same((PILL_HEIGHT / 2.0) as u8),
            theme::BG_ELEVATED,
            Stroke::new(1.0, theme::BORDER),
            StrokeKind::Inside,
        );
        ui.painter().circle_filled(
            egui::pos2(rect.left() + 9.0, rect.center().y),
            3.0,
            pill_dot_color(*kind),
        );
        ui.painter().text(
            egui::pos2(rect.left() + 17.0, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            FontId::proportional(theme::SMALL_SIZE),
            theme::TEXT_SECONDARY,
        );
        x = rect.right() + PILL_GAP;
    }
    x
}

fn counts_pills(
    counts: &crate::open_workspace::CountsState,
) -> Vec<(made_remote::git::PillKind, usize)> {
    match counts {
        crate::open_workspace::CountsState::Ready(counts) => counts.nonzero(),
        _ => Vec::new(),
    }
}

fn counts_summary(counts: &crate::open_workspace::CountsState) -> Option<String> {
    match counts {
        crate::open_workspace::CountsState::Ready(counts) => counts.summary(),
        _ => None,
    }
}

/// Middle-ellipsize `text` to fit `width` in `font`.
pub(crate) fn middle_ellipsized(ui: &Ui, text: &str, font: &FontId, width: f32) -> String {
    let full = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), theme::TEXT_PRIMARY)
        .size()
        .x;
    if full <= width {
        return text.to_owned();
    }
    let chars = text.chars().count().max(1);
    let per_char = full / chars as f32;
    let budget = ((width / per_char).floor() as usize).max(3);
    theme::truncate_middle(text, budget)
}

/// Rows of the launch area, top to bottom: target row height (`Launch in`),
/// gap, button row height, and the top/bottom padding (wide 20/6/26, 8/10;
/// compact 18/4/24, 6/8).
pub fn launch_area_metrics(compact: bool) -> (f32, f32, f32, f32, f32) {
    if compact {
        (18.0, 4.0, 24.0, 6.0, 8.0)
    } else {
        (20.0, 6.0, 26.0, 8.0, 10.0)
    }
}

fn open_workspace_surface(model: &mut AppModel, ui: &mut Ui, layout: &Layout) {
    let mut command: Option<ScreenCommand> = None;
    let screen = ui.max_rect();
    // The card grows with the window inside margins that let the backdrop
    // show around it.
    // Its top edge never enters the title-bar band.
    let (margin_x, margin_y) = open_workspace_card_margins(layout.compact);
    let top = margin_y.max(layout.content_top());
    let card = egui::Rect::from_min_max(
        screen.min + egui::vec2(margin_x, top),
        egui::pos2(
            (screen.right() - margin_x).max(screen.left() + margin_x + 1.0),
            (screen.bottom() - margin_y).max(screen.top() + top + 1.0),
        ),
    );
    let native_backdrop_applied = model.native_backdrop().is_applied();
    theme::paint_glass_card(ui.painter(), card, layout, native_backdrop_applied);
    let Some(open) = model.open_workspace() else {
        return;
    };
    let selected_host = open.selected_host();
    let compact = layout.compact;
    let pad_x = if compact { 10.0 } else { 12.0 };
    let separator = |ui: &Ui, y: f32| {
        ui.painter().line_segment(
            [
                egui::pos2(card.left() + 1.0, y - 0.5),
                egui::pos2(card.right() - 1.0, y - 0.5),
            ],
            Stroke::new(1.0, theme::BORDER_HEADER),
        );
    };

    // Brand row; its controls register last for the Tab order.
    let brand_height = if compact { 32.0 } else { 40.0 };
    let brand = egui::Rect::from_min_size(card.min, egui::vec2(card.width(), brand_height));
    theme::paint_glass_card_header(ui, brand, layout, native_backdrop_applied);
    theme::paint_card_border(ui, card, layout);
    // The compact layout has room for one side; its switch comes first in the
    // Tab order.
    // A host without agents has no sessions side to switch to or to split for.
    let offered = model.screen_sessions_offered();
    let switch = (compact && offered).then(|| side_switch_ui(model, ui, brand, &mut command));
    let split = !compact && offered;
    let sessions_shown = split || (offered && model.screen_sessions_shown());
    let folder_shown = split || !sessions_shown;

    // Host bar.
    let host_pad_y = if compact { 6.0 } else { 8.0 };
    let host_height = if compact { 40.0 } else { 44.0 };
    let host_bar = egui::Rect::from_min_size(
        egui::pos2(card.left(), brand.bottom()),
        egui::vec2(card.width(), host_height + 2.0 * host_pad_y),
    );
    host_bar_ui(model, ui, host_bar, pad_x, host_height, &mut command);
    separator(ui, host_bar.bottom());

    // Everything below the host bar is laid out top-down in a child ui.
    let body = egui::Rect::from_min_max(
        egui::pos2(card.left() + 1.0, host_bar.bottom()),
        egui::pos2(card.right() - 1.0, card.bottom() - 1.0),
    );
    let mut body_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    body_ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);

    let worktrees_shown = model
        .open_workspace()
        .is_some_and(crate::open_workspace::OpenWorkspace::worktrees_shown);
    let worktree_count = model
        .open_workspace()
        .map_or(0, |open| open.worktrees().len());
    let wt_head = if compact { 22.0 } else { 26.0 };
    let wt_pad = if compact { 4.0 } else { 10.0 };
    let toolbar_height = if compact { 36.0 } else { 40.0 };
    let tree_pad = if compact { 2.0 } else { 4.0 };
    let min_tree = 4.0 * OPEN_WORKSPACE_ROW_HEIGHT + 2.0 * tree_pad;
    let form_height = new_worktree_form_height(model, layout);
    let min_rows = if form_height > 0.0 { 1.0 } else { 2.0 };
    let side_width = if split {
        (body.width() / 2.0).floor()
    } else {
        body.width()
    };
    // Least height of everything above the launch bar with the worktree list
    // and the New worktree form open, whatever is shown now.
    let busiest = toolbar_height
        + min_tree
        + 1.0
        + wt_head
        + wt_pad
        + new_worktree_form_base_height(layout)
        + OPEN_WORKSPACE_ROW_HEIGHT
        + 1.0;
    let launch_form = launch_form(
        model,
        ui,
        compact,
        side_width - 2.0 * pad_x,
        body.height() - busiest,
    );
    let launch_height = launch_form.height(compact);
    let notices = screen_notices(model);
    let notices_height = notices_height(layout, &notices);

    // Transient panels above the sides: form, removal, prompt, report.
    let panels_budget = (body.height()
        - notices_height
        - launch_height
        - toolbar_height
        - min_tree
        - if worktrees_shown {
            1.0 + wt_head + wt_pad + form_height + min_rows * (OPEN_WORKSPACE_ROW_HEIGHT + 1.0)
        } else {
            0.0
        })
    .max(48.0);
    egui::ScrollArea::vertical()
        .id_salt("made-open-workspace-panels")
        .max_height(panels_budget)
        .auto_shrink([false, true])
        .show(&mut body_ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            screen_panels(model, ui, layout, selected_host, &mut command);
        });

    if !notices.is_empty() {
        notices_ui(&mut body_ui, layout, pad_x, &notices, &mut command);
        body_ui.add_space(NOTICE_GAP);
        separator(ui, body_ui.cursor().top());
    }

    let sides = egui::Rect::from_min_max(
        egui::pos2(body.left(), body_ui.cursor().top().min(body.bottom())),
        body.max,
    );
    let (folder_side, sessions_side) = if split {
        sides.split_left_right_at_x(sides.left() + side_width)
    } else {
        (sides, sides)
    };
    if folder_shown {
        let mut side = ui.new_child(
            UiBuilder::new()
                .max_rect(folder_side)
                .layout(egui::Layout::top_down(Align::Min)),
        );
        side.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        toolbar_ui(
            model,
            &mut side,
            layout,
            toolbar_height,
            pad_x,
            &mut command,
        );
        let remaining = side.available_height();
        let wt_rows_space = if worktrees_shown {
            let natural = worktree_count as f32 * (OPEN_WORKSPACE_ROW_HEIGHT + 1.0);
            let max = (remaining - launch_height - min_tree - 1.0 - wt_head - wt_pad - form_height)
                .max(min_rows * (OPEN_WORKSPACE_ROW_HEIGHT + 1.0));
            natural
                .min(max)
                .min(6.0 * (OPEN_WORKSPACE_ROW_HEIGHT + 1.0))
        } else {
            0.0
        };
        let wt_height = if worktrees_shown {
            1.0 + wt_head + wt_pad + form_height + wt_rows_space
        } else {
            0.0
        };
        let tree_height = (remaining - launch_height - wt_height).max(OPEN_WORKSPACE_ROW_HEIGHT);
        folder_area_ui(
            model,
            &mut side,
            layout,
            tree_height,
            tree_pad,
            &mut command,
        );
        if worktrees_shown {
            worktrees_ui(
                model,
                &mut side,
                layout,
                wt_head,
                form_height,
                wt_rows_space,
                &mut command,
            );
        }
        launch_bar_ui(model, &mut side, layout, pad_x, launch_form, &mut command);
    }
    if sessions_shown {
        let output = crate::recent_sessions_view::sessions_side_ui(
            model,
            ui,
            layout,
            sessions_side,
            toolbar_height,
            !folder_shown,
        );
        if output.escape_used {
            ui.ctx()
                .data_mut(|data| data.insert_temp(field_escape_id(), true));
        }
        if command.is_none() {
            command = output
                .answer_delete
                .map(ScreenCommand::AnswerDeleteSession)
                .or(output.ask_delete.map(ScreenCommand::AskDeleteSession))
                .or(output.open.map(ScreenCommand::OpenSession));
        }
    }
    if split {
        ui.painter().line_segment(
            [
                egui::pos2(sessions_side.left() + 0.5, sides.top()),
                egui::pos2(sessions_side.left() + 0.5, sides.bottom()),
            ],
            Stroke::new(1.0, theme::BORDER_HEADER),
        );
    }

    // Brand row controls last: Close ends the Tab order.
    brand_row_ui(ui, layout, brand, pad_x, switch, &mut command);

    screen_keyboard(model, ui, (folder_shown, sessions_shown), &mut command);
    apply_screen_command(model, ui, command);
}

/// Stable id for a segment of the compact layout's switch between the folder
/// side and the sessions side.
pub fn side_switch_id(sessions: bool) -> egui::Id {
    egui::Id::unique(("made-side-switch", sessions))
}

/// The compact layout's switch, centered in the brand row. Returns its place.
fn side_switch_ui(
    model: &AppModel,
    ui: &mut Ui,
    brand: egui::Rect,
    command: &mut Option<ScreenCommand>,
) -> egui::Rect {
    const HEIGHT: f32 = 24.0;
    const PAD: f32 = 14.0;
    let font = FontId::proportional(theme::BODY_SIZE);
    let segments = [(false, "Folder"), (true, "Recent sessions")];
    let widths = segments.map(|(_, label)| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), font.clone(), theme::TEXT_PRIMARY)
            .size()
            .x
            .ceil()
            + 2.0 * PAD
    });
    let switch = egui::Rect::from_center_size(
        brand.center().round(),
        egui::vec2(widths[0] + widths[1], HEIGHT),
    );
    let step = ui.input(|input| {
        (
            input.key_pressed(egui::Key::ArrowLeft),
            input.key_pressed(egui::Key::ArrowRight),
        )
    });
    for (sessions, _) in segments {
        let toward = if sessions { step.0 } else { step.1 };
        ui.memory_mut(|memory| {
            if toward && memory.has_focus(side_switch_id(sessions)) {
                memory.request_focus(side_switch_id(!sessions));
            }
        });
    }
    let shown = model.screen_sessions_shown();
    let mut left = switch.left();
    for ((sessions, label), width) in segments.into_iter().zip(widths) {
        let id = side_switch_id(sessions);
        let rect =
            egui::Rect::from_min_size(egui::pos2(left, switch.top()), egui::vec2(width, HEIGHT));
        left += width;
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: false,
                    horizontal_arrows: true,
                    vertical_arrows: false,
                    escape: false,
                },
            );
        });
        let response = ui.interact(rect, id, Sense::click());
        let selected = shown == sessions;
        let fill = if selected {
            theme::BG_SELECTED
        } else if response.hovered() {
            theme::BG_HOVER
        } else {
            Color32::TRANSPARENT
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            if selected || response.hovered() {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            },
        );
        response
            .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
        if response.has_focus() {
            theme::paint_focus_ring(ui, rect, CornerRadius::same(6), theme::BG_CARD);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let keyboard = response.has_focus()
            && ui.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
            });
        if response.clicked() || keyboard {
            *command = Some(ScreenCommand::ShowSessions(sessions));
        }
    }
    switch
}

fn brand_row_ui(
    ui: &mut Ui,
    layout: &Layout,
    rect: egui::Rect,
    pad_x: f32,
    switch: Option<egui::Rect>,
    command: &mut Option<ScreenCommand>,
) {
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(egui::Rect::from_min_max(
                rect.min + egui::vec2(pad_x, 0.0),
                rect.max - egui::vec2(pad_x - 4.0, 0.0),
            ))
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 8.0;
    theme::wordmark_brand(&mut row);
    row.label(theme::micro(APP_VERSION));
    let title = row.painter().layout_no_wrap(
        "Open workspace".to_owned(),
        FontId::proportional(13.0),
        theme::TEXT_PRIMARY,
    );
    // The title gives way to the switch.
    let title_right = row.cursor().left() + 1.0 + 8.0 + title.size().x + 12.0;
    if switch.is_none_or(|switch| title_right <= switch.left()) {
        let (divider, _) = row.allocate_exact_size(egui::vec2(1.0, 14.0), Sense::hover());
        row.painter().rect_filled(divider, 0.0, theme::BORDER);
        row.label(title);
    }
    row.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let close = theme::icon_action(
            ui,
            picker_control_id("close"),
            theme::IconGlyph::Close,
            "Close",
            false,
            layout.button_height,
            theme::BG_CARD,
        );
        if close.activated {
            *command = Some(ScreenCommand::Close);
        }
    });
}

fn host_bar_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    rect: egui::Rect,
    pad_x: f32,
    height: f32,
    command: &mut Option<ScreenCommand>,
) {
    let hosts = model.screen_hosts();
    let selected = model
        .open_workspace()
        .map(crate::open_workspace::OpenWorkspace::selected_host);
    let adding = model
        .screen_form()
        .is_some_and(|form| form.editing.is_none());
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + pad_x, rect.top()),
        egui::pos2(rect.right() - pad_x, rect.bottom()),
    );
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    let mut order: Vec<egui::Id> = hosts
        .iter()
        .map(|host| open_workspace_host_id(host.id))
        .collect();
    order.push(open_workspace_add_host_id());
    let focused = ui.ctx().memory(|memory| memory.focused());
    let step = ui.input(|input| {
        if input.key_pressed(egui::Key::ArrowRight) {
            1
        } else if input.key_pressed(egui::Key::ArrowLeft) {
            -1
        } else {
            0
        }
    });
    if let Some(index) = focused.and_then(|focused| order.iter().position(|id| *id == focused)) {
        if step != 0 {
            let next = (index as isize + step).clamp(0, order.len() as isize - 1) as usize;
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(order[next]));
        }
    }
    egui::ScrollArea::horizontal()
        .id_salt("made-host-bar")
        .auto_shrink([false, false])
        .max_height(inner.height())
        .show(&mut bar, |ui| {
            ui.set_min_height(inner.height());
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for host in &hosts {
                    host_button_ui(ui, host, Some(host.id) == selected, height, command);
                }
                add_host_button_ui(ui, height, adding, command);
            });
        });
}

fn host_button_ui(
    ui: &mut Ui,
    host: &crate::app::ScreenHost,
    selected: bool,
    height: f32,
    command: &mut Option<ScreenCommand>,
) {
    let id = open_workspace_host_id(host.id);
    let ssh = match host.id {
        crate::open_workspace::HostId::Ssh(id) => Some(id),
        crate::open_workspace::HostId::Local => None,
    };
    let name = sanitize_display(&host.name, 128);
    let address = sanitize_display(&host.address, 300);
    let name_font = FontId::proportional(theme::BODY_SIZE);
    let address_font = FontId::monospace(10.5);
    let marks: Vec<IntegrationRef> = host.detected.clone().unwrap_or_default();
    let name_width = ui
        .painter()
        .layout_no_wrap(name.clone(), name_font.clone(), theme::TEXT_SECONDARY)
        .size()
        .x
        .min(220.0);
    let marks_width = if marks.is_empty() {
        0.0
    } else {
        2.0 + marks.len() as f32 * 16.0
    };
    let address_width = ui
        .painter()
        .layout_no_wrap(address.clone(), address_font.clone(), theme::TEXT_TERTIARY)
        .size()
        .x
        .min(220.0);
    let text_width = (name_width + marks_width).max(address_width);
    let actions_width = if ssh.is_some() { 6.0 + 24.0 - 4.0 } else { 0.0 };
    let width = 10.0 + 16.0 + 8.0 + text_width + actions_width + 10.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: false,
                escape: false,
            },
        );
    });
    let actions_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - 10.0 + 4.0 - 24.0, rect.center().y - 12.0),
        egui::vec2(24.0, 24.0),
    );
    let menu_open = ssh.is_some_and(|ssh| egui::Popup::is_id_open(ui.ctx(), host_menu_id(ssh)));
    let hovered = response.hovered() || ui.rect_contains_pointer(rect);
    let fill = if selected {
        theme::BG_SELECTED
    } else if hovered {
        theme::BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let text_color = if selected || hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 10.0, rect.center().y - 8.0),
        egui::Vec2::splat(16.0),
    );
    theme::paint_icon(
        ui.painter(),
        icon_rect,
        host_icon_glyph(host.id),
        if selected {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_TERTIARY
        },
    );
    if let Some(state) = &host.connection {
        ui.painter().extend(theme::host_status_shapes(
            icon_rect.right_bottom() + egui::vec2(-2.0, -2.0),
            connection_glyph(state),
            if fill == Color32::TRANSPARENT {
                theme::BG_CARD
            } else {
                fill
            },
        ));
    }
    let text_left = icon_rect.right() + 8.0;
    let name_center = rect.center().y - 7.5;
    let address_center = rect.center().y + 7.5;
    theme::paint_ellipsized_centered(
        ui.painter(),
        text_left,
        name_center,
        &name,
        name_font,
        text_color,
        name_width.max(1.0),
    );
    let mut mark_x = text_left + name_width + 4.0;
    for tui in &marks {
        let leading = mark_leading(tui.descriptor().mark);
        let mark_rect = egui::Rect::from_center_size(
            egui::pos2(mark_x + 6.0, name_center),
            egui::Vec2::splat(12.0),
        );
        if let theme::MenuLeading::Image { uri, bytes } = leading {
            egui::Image::from_bytes(uri, bytes).paint_at(ui, mark_rect);
        }
        mark_x += 16.0;
    }
    theme::paint_ellipsized_centered(
        ui.painter(),
        text_left,
        address_center,
        &address,
        address_font,
        theme::TEXT_TERTIARY,
        address_width.max(1.0),
    );
    let label = host_accessible_label(host);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.clone())
    });
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, CornerRadius::same(6), theme::BG_CARD);
        response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    if (response.clicked() || keyboard) && !selected {
        *command = Some(ScreenCommand::SelectHost(host.id));
    }
    let Some(ssh) = ssh else {
        response.on_hover_ui(|ui| host_tooltip_ui(ui, host));
        return;
    };
    let context_key = response.has_focus()
        && ui.input(|input| {
            (input.key_pressed(egui::Key::F10) && input.modifiers.shift)
                || input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key {
                            key: egui::Key::F10,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.shift
                    )
                })
        });
    let response = response.on_hover_ui(|ui| host_tooltip_ui(ui, host));
    response.context_menu(|ui| host_actions_menu(ui, ssh, command));
    // The ⋯ button is revealed by hover or focus and stays a 24×24 target.
    let actions_focused = ui
        .ctx()
        .memory(|memory| memory.has_focus(host_actions_id(ssh)));
    let reveal = hovered || response.has_focus() || actions_focused || menu_open;
    let actions = ui.interact(actions_rect, host_actions_id(ssh), Sense::click());
    if reveal {
        let open = menu_open;
        let action_fill = if open || actions.hovered() {
            theme::BG_HOVER
        } else {
            Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(actions_rect, CornerRadius::same(6), action_fill);
        theme::paint_icon(
            ui.painter(),
            actions_rect,
            theme::IconGlyph::More,
            if open || actions.hovered() {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_TERTIARY
            },
        );
    }
    if actions.has_focus() {
        theme::paint_focus_ring(ui, actions_rect, CornerRadius::same(6), fill);
    }
    let actions_keyboard = actions.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let toggle = actions.clicked() || actions_keyboard || context_key;
    let actions = actions.on_hover_text("Host actions");
    actions.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Host actions"));
    egui::Popup::menu(&actions)
        .id(host_menu_id(ssh))
        .open_memory(toggle.then_some(egui::SetOpenCommand::Toggle))
        .show(|ui| host_actions_menu(ui, ssh, command));
}

fn host_actions_menu(
    ui: &mut Ui,
    ssh: made_remote::protocol::AuthorityId,
    command: &mut Option<ScreenCommand>,
) {
    ui.set_min_width(168.0);
    for action in crate::ssh_servers::host_actions(crate::open_workspace::HostId::Ssh(ssh)) {
        if *action == crate::ssh_servers::HostAction::Remove {
            ui.separator();
        }
        let label = match action {
            crate::ssh_servers::HostAction::TestConnection => action.label().to_owned(),
            _ => format!("{}…", action.label()),
        };
        let item = theme::ghost_action(
            ui,
            host_action_item_id(ssh, *action),
            &label,
            false,
            26.0,
            theme::BG_CARD,
        );
        if item.activated {
            *command = Some(match action {
                crate::ssh_servers::HostAction::Edit => ScreenCommand::EditHost(ssh),
                crate::ssh_servers::HostAction::TestConnection => ScreenCommand::TestHost(ssh),
                crate::ssh_servers::HostAction::Remove => ScreenCommand::RemoveHost(ssh),
            });
            ui.close();
        }
    }
}

fn add_host_button_ui(ui: &mut Ui, height: f32, open: bool, command: &mut Option<ScreenCommand>) {
    let id = open_workspace_add_host_id();
    let font = FontId::proportional(theme::BUTTON_SIZE);
    let text = ui
        .painter()
        .layout_no_wrap("Add host".to_owned(), font.clone(), theme::TEXT_TERTIARY)
        .size()
        .x;
    let width = 8.0 + 16.0 + 6.0 + text + 12.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: false,
                escape: false,
            },
        );
    });
    let hovered = response.hovered();
    let fill = if open {
        theme::BG_SELECTED
    } else if hovered {
        theme::BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let color = if open || hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_TERTIARY
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let icon = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 8.0, rect.center().y - 8.0),
        egui::Vec2::splat(16.0),
    );
    theme::paint_icon(ui.painter(), icon, theme::IconGlyph::Plus, color);
    ui.painter().text(
        egui::pos2(icon.right() + 6.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Add host",
        font,
        color,
    );
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, CornerRadius::same(6), theme::BG_CARD);
        response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let response = response.on_hover_text("Add an SSH host");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Add host"));
    if response.clicked() || keyboard {
        *command = Some(ScreenCommand::AddHost);
    }
}

fn screen_panels(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    selected_host: crate::open_workspace::HostId,
    command: &mut Option<ScreenCommand>,
) {
    let pad_x = if layout.compact { 10.0 } else { 12.0 };
    if model.screen_form().is_some() {
        host_form_ui(model, ui, layout, command);
    }
    if let Some(message) = model.screen_removal().map(str::to_owned) {
        panel_frame(ui, pad_x, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(theme::body(sanitize_display(&message, 300)));
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let remove = theme::ghost_action(
                        ui,
                        picker_control_id("remove-confirm"),
                        "Remove",
                        false,
                        layout.button_height,
                        theme::BG_HEADER,
                    );
                    if remove.activated {
                        *command = Some(ScreenCommand::Removal(true));
                    }
                    let cancel = theme::ghost_action(
                        ui,
                        picker_control_id("remove-cancel"),
                        "Cancel",
                        false,
                        layout.button_height,
                        theme::BG_HEADER,
                    );
                    if cancel.activated {
                        *command = Some(ScreenCommand::Removal(false));
                    }
                });
            });
        });
    }
    if let Some(text) = model.screen_prompt().map(|prompt| prompt.text.clone()) {
        let class = crate::remote_session::classify_prompt(&text);
        let changed = matches!(
            class,
            crate::remote_session::SshPromptClass::ChangedHostKey { .. }
        );
        panel_frame(ui, pad_x, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            match &class {
                crate::remote_session::SshPromptClass::ChangedHostKey { .. } => {
                    ui.label(theme::body(
                        "The host key of this server changed. Made refused it.",
                    ));
                }
                crate::remote_session::SshPromptClass::UnknownHost { text } => {
                    ui.label(theme::body(
                        "This host is not trusted yet. Approve only if the fingerprint matches.",
                    ));
                    ui.label(theme::mono(
                        sanitize_display(text, 700),
                        10.5,
                        theme::TEXT_SECONDARY,
                    ));
                }
                crate::remote_session::SshPromptClass::Secret { text } => {
                    ui.label(theme::body(sanitize_display(text, 400)));
                    let edit = egui::TextEdit::singleline(model.prompt_draft())
                        .id(ssh_field_id("screen-prompt"))
                        .password(true)
                        .desired_width(f32::INFINITY);
                    let response = ui.add(edit);
                    if response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    {
                        *command = Some(ScreenCommand::Prompt(true));
                    }
                }
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if !changed {
                    let approve = theme::primary_action(
                        ui,
                        picker_control_id("prompt-approve"),
                        "Continue",
                        layout.button_height,
                        true,
                        theme::BG_HEADER,
                    );
                    if approve.activated {
                        *command = Some(ScreenCommand::Prompt(true));
                    }
                }
                let cancel = theme::ghost_action(
                    ui,
                    picker_control_id("prompt-cancel"),
                    if changed { "Refuse key" } else { "Cancel" },
                    false,
                    layout.button_height,
                    theme::BG_HEADER,
                );
                if cancel.activated {
                    *command = Some(ScreenCommand::Prompt(false));
                }
            });
        });
    }
    if let crate::open_workspace::HostId::Ssh(ssh) = selected_host {
        if model.ssh_selected() == Some(ssh) && model.ssh_host_key_changed() {
            panel_frame(ui, pad_x, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(theme::body(
                    "The stored key no longer matches this server. Forget it only if the server key change was expected.",
                ));
                let forget = theme::secondary_action(
                    ui,
                    picker_control_id("forget-host-key"),
                    "Forget old host key",
                    layout.button_height,
                    true,
                    theme::BG_HEADER,
                );
                if forget.activated {
                    *command = Some(ScreenCommand::ForgetHostKey);
                }
            });
        }
        if model.screen_consent_pending() {
            panel_frame(ui, pad_x, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.label(theme::body(
                    "Browsing this server needs Made's helper there. Approve to stage it for this server and version; no password is written to disk.",
                ));
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let approve = theme::primary_action(
                        ui,
                        picker_control_id("consent-approve"),
                        "Approve",
                        layout.button_height,
                        true,
                        theme::BG_HEADER,
                    );
                    if approve.activated {
                        *command = Some(ScreenCommand::Consent(true));
                    }
                    let refuse = theme::ghost_action(
                        ui,
                        picker_control_id("consent-refuse"),
                        "Not now",
                        false,
                        layout.button_height,
                        theme::BG_HEADER,
                    );
                    if refuse.activated {
                        *command = Some(ScreenCommand::Consent(false));
                    }
                });
            });
        }
    }
}

/// A panel row of the screen. A panel whose content added nothing is not
/// painted, so the screen never shows an empty notice line.
fn panel_frame(ui: &mut Ui, pad_x: f32, add: impl FnOnce(&mut Ui)) {
    let mut prepared = egui::Frame::new()
        .fill(theme::BG_HEADER)
        .inner_margin(egui::Margin::symmetric(pad_x as i8, 8))
        .begin(ui);
    prepared
        .content_ui
        .set_width(prepared.content_ui.available_width());
    add(&mut prepared.content_ui);
    if prepared.content_ui.min_rect().height() < 1.0 {
        return;
    }
    prepared.end(ui);
    let rect = ui.min_rect();
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.bottom() - 0.5),
            egui::pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
}

fn host_form_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    command: &mut Option<ScreenCommand>,
) {
    use crate::ssh_servers::HostField;
    let Some(state) = model.screen_form().cloned() else {
        return;
    };
    let pad_x = if layout.compact { 10.0 } else { 16.0 };
    let mut test = false;
    panel_frame(ui, pad_x, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if state.editing.is_some() {
                    "EDIT SSH HOST"
                } else {
                    "ADD SSH HOST"
                })
                .font(FontId::proportional(theme::SECTION_SIZE))
                .color(theme::TEXT_TERTIARY),
            );
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(theme::micro(
                    "Saved hosts keep no passwords, keys or prompt answers.",
                ));
            });
        });
        let fields: [(HostField, &str, bool); 6] = [
            (HostField::Name, "Display name", false),
            (HostField::Host, "Host or SSH alias", false),
            (HostField::User, "User", true),
            (HostField::Port, "Port", true),
            (HostField::KeyFile, "Key file", true),
            (HostField::Directory, "Initial remote directory", true),
        ];
        let columns = 3;
        let gap = 12.0;
        let width =
            ((ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32).max(80.0);
        for chunk in fields.chunks(columns) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (field, label, optional) in chunk {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(theme::micro(*label));
                                if *optional {
                                    ui.label(
                                        RichText::new("optional")
                                            .font(FontId::proportional(theme::SECTION_SIZE))
                                            .color(theme::TEXT_DISABLED),
                                    );
                                }
                            });
                            if let Some(form) = model.screen_form_mut() {
                                let text = match field {
                                    HostField::Name => &mut form.name,
                                    HostField::Host => &mut form.host,
                                    HostField::User => &mut form.user,
                                    HostField::Port => &mut form.port,
                                    HostField::KeyFile => &mut form.key_file,
                                    HostField::Directory => &mut form.directory,
                                };
                                let response = ui.add(
                                    egui::TextEdit::singleline(text)
                                        .id(host_form_field_id(*field))
                                        .desired_width(width)
                                        .margin(egui::Margin::symmetric(8, 6)),
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(egui::Role::TextInput, true, *label)
                                });
                                if response.lost_focus()
                                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                                {
                                    *command = Some(ScreenCommand::SaveForm);
                                }
                            }
                            if let Some((_, error)) =
                                state.errors.iter().find(|(errored, _)| errored == field)
                            {
                                ui.label(
                                    RichText::new(*error)
                                        .font(FontId::proportional(theme::SECTION_SIZE))
                                        .color(theme::ERROR),
                                );
                            }
                        },
                    );
                }
            });
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if state.editing.is_some() {
                let action = theme::secondary_action(
                    ui,
                    picker_control_id("form-test"),
                    "Test connection",
                    layout.button_height,
                    true,
                    theme::BG_HEADER,
                );
                test = action.activated;
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                let save = theme::primary_action(
                    ui,
                    picker_control_id("form-save"),
                    "Save host",
                    layout.button_height,
                    true,
                    theme::BG_HEADER,
                );
                if save.activated {
                    *command = Some(ScreenCommand::SaveForm);
                }
                let cancel = theme::ghost_action(
                    ui,
                    picker_control_id("form-cancel"),
                    "Cancel",
                    false,
                    layout.button_height,
                    theme::BG_HEADER,
                );
                if cancel.activated {
                    *command = Some(ScreenCommand::CancelForm);
                }
            });
        });
    });
    if test {
        if let Some(id) = state.editing {
            *command = Some(ScreenCommand::TestHost(id));
        }
    }
}

fn toolbar_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    height: f32,
    pad_x: f32,
    command: &mut Option<ScreenCommand>,
) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(egui::vec2(pad_x, 0.0)))
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 4.0;
    let up = theme::icon_action(
        &mut bar,
        picker_control_id("up"),
        theme::IconGlyph::Up,
        "Go to the parent folder",
        false,
        layout.button_height,
        theme::BG_CARD,
    );
    if up.activated {
        *command = Some(ScreenCommand::Up);
    }
    let refresh = theme::icon_action(
        &mut bar,
        picker_control_id("refresh"),
        theme::IconGlyph::Refresh,
        "Refresh folders",
        false,
        layout.button_height,
        theme::BG_CARD,
    );
    if refresh.activated {
        *command = Some(ScreenCommand::Refresh);
    }
    bar.add_space(6.0);
    let (divider, _) = bar.allocate_exact_size(egui::vec2(1.0, 14.0), Sense::hover());
    bar.painter().rect_filled(divider, 0.0, theme::BORDER);
    bar.add_space(6.0);

    let target = model
        .open_workspace()
        .and_then(crate::open_workspace::OpenWorkspace::launch_target)
        .map(|path| sanitize_display(&path.display().to_string(), 900))
        .unwrap_or_default();
    let error = model.screen_address_error();
    let id = picker_path_id();
    let editing = bar.ctx().memory(|memory| memory.has_focus(id));
    let mut draft = bar
        .ctx()
        .data(|data| data.get_temp::<String>(address_draft_id()))
        .unwrap_or_default();
    if !editing && error.is_none() {
        draft = target.clone();
    }
    let field_height = if layout.compact { 24.0 } else { 26.0 };
    let (field, _) = bar.allocate_exact_size(
        egui::vec2(bar.available_width().max(40.0), field_height),
        Sense::hover(),
    );
    bar.painter()
        .rect_filled(field, CornerRadius::same(4), theme::BG_SELECTED);
    let text_rect = field.shrink2(egui::vec2(8.0, 0.0));
    let text_rect = if error.is_some() {
        egui::Rect::from_min_max(text_rect.min, text_rect.max - egui::vec2(20.0, 0.0))
    } else {
        text_rect
    };
    let mut field_ui = bar.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    field_ui.spacing_mut().interact_size.y = field_height;
    let output = egui::TextEdit::singleline(&mut draft)
        .id(id)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
        .align(Align2::LEFT_CENTER)
        .font(FontId::monospace(10.5))
        .text_color(theme::TEXT_PRIMARY)
        .desired_width(text_rect.width())
        .clip_text(true)
        .show(&mut field_ui);
    let response = output.response.response.clone();
    if response.gained_focus() {
        let mut state = output.state;
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(draft.chars().count()),
            )));
        state.store(bar.ctx(), id);
    }
    let enter = response.lost_focus() && bar.input(|input| input.key_pressed(egui::Key::Enter));
    let escape = response.lost_focus() && bar.input(|input| input.key_pressed(egui::Key::Escape));
    if enter {
        *command = Some(ScreenCommand::Navigate(draft.clone()));
        response.request_focus();
    }
    if escape {
        draft = target.clone();
        model.screen_clear_address_error();
        bar.ctx()
            .data_mut(|data| data.insert_temp(field_escape_id(), true));
    }
    bar.ctx()
        .data_mut(|data| data.insert_temp(address_draft_id(), draft));
    if response.has_focus() {
        theme::paint_focus_ring(&bar, field, CornerRadius::same(4), theme::BG_CARD);
    }
    if let Some(error) = error {
        let center = egui::pos2(field.right() - 12.0, field.center().y);
        bar.painter().circle_filled(center, 7.0, theme::ERROR);
        bar.painter().text(
            center,
            Align2::CENTER_CENTER,
            "!",
            FontId::monospace(11.0),
            theme::ACCENT_TEXT,
        );
        let _ = error;
    }
    let response = if target.is_empty() {
        response.on_hover_text("Type an absolute folder path and press Enter")
    } else {
        response.on_hover_ui(|ui| path_tooltip_ui(ui, &target))
    };
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::TextInput, true, format!("Folder path {target}"))
    });
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.bottom() - 0.5),
            egui::pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
}

/// Space above each notice, and below the last one of the notice line.
const NOTICE_GAP: f32 = 6.0;

/// One line of the screen's notices.
struct ScreenNoticeLine {
    fill: Color32,
    tone: Color32,
    text: String,
    dismiss: Option<NoticeDismiss>,
}

impl ScreenNoticeLine {
    fn error(text: String, dismiss: NoticeDismiss) -> Self {
        Self {
            fill: theme::ERROR_TINT,
            tone: theme::ERROR,
            text,
            dismiss: Some(dismiss),
        }
    }

    /// A notice line never renders empty.
    fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }
}

/// A folder of this computer that could not be listed, which its tree tells.
fn local_tree_notice(model: &AppModel) -> Option<(crate::app::ScreenNotice, String)> {
    let local = model
        .open_workspace()
        .is_some_and(|open| open.selected_host() == crate::open_workspace::HostId::Local);
    model
        .screen_visible_notices()
        .into_iter()
        .find(|(kind, _)| local && *kind == crate::app::ScreenNotice::Tree)
}

/// The notice line above both sides: what failed on the host, in the address
/// bar or in a launch.
fn screen_notices(model: &mut AppModel) -> Vec<ScreenNoticeLine> {
    let mut notices = Vec::new();
    if let Some(failure) = model.screen_connection_failure() {
        notices.push(ScreenNoticeLine::error(
            sanitize_display(failure, 600),
            NoticeDismiss::Failure,
        ));
    }
    if let Some((tested, report)) = model.screen_test_report() {
        let report = sanitize_display(report, 600);
        let name = model
            .screen_hosts()
            .into_iter()
            .find(|host| host.id == crate::open_workspace::HostId::Ssh(tested))
            .map(|host| sanitize_display(&host.name, 128))
            .unwrap_or_default();
        notices.push(ScreenNoticeLine::error(
            if name.is_empty() {
                report
            } else {
                format!("{name}: {report}")
            },
            NoticeDismiss::Report,
        ));
    }
    let in_tree = local_tree_notice(model).map(|(kind, _)| kind);
    for (kind, text) in model.screen_visible_notices() {
        if in_tree == Some(kind) {
            continue;
        }
        let text = match kind {
            crate::app::ScreenNotice::Address => format!(
                "{} · Press Esc to restore {}.",
                text,
                sanitize_display(&picker_current_target(model).unwrap_or_default(), 300)
            ),
            _ => sanitize_display(&text, 600),
        };
        notices.push(ScreenNoticeLine::error(text, NoticeDismiss::Notice(kind)));
    }
    notices.retain(ScreenNoticeLine::has_text);
    notices
}

fn notice_height(layout: &Layout) -> f32 {
    if layout.compact {
        26.0
    } else {
        30.0
    }
}

/// Height of the notice line with its gaps; nothing without notices.
fn notices_height(layout: &Layout, notices: &[ScreenNoticeLine]) -> f32 {
    if notices.is_empty() {
        0.0
    } else {
        notices.len() as f32 * (NOTICE_GAP + notice_height(layout)) + NOTICE_GAP
    }
}

fn notices_ui(
    ui: &mut Ui,
    layout: &Layout,
    pad_x: f32,
    notices: &[ScreenNoticeLine],
    command: &mut Option<ScreenCommand>,
) {
    for notice in notices {
        ui.add_space(NOTICE_GAP);
        let area = ui.available_rect_before_wrap();
        let mut strip = ui.new_child(
            UiBuilder::new()
                .max_rect(area.shrink2(egui::vec2(pad_x, 0.0)))
                .layout(egui::Layout::top_down(Align::Min)),
        );
        let id = notice.dismiss.map(NoticeDismiss::id);
        if notice_strip(
            &mut strip,
            layout,
            notice.fill,
            notice.tone,
            &notice.text,
            &notice.text,
            id,
        ) {
            *command = notice.dismiss.map(NoticeDismiss::command);
        }
        ui.add_space(notice_height(layout));
    }
}

fn folder_area_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    height: f32,
    pad: f32,
    command: &mut Option<ScreenCommand>,
) {
    let (area, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let mut area_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    area_ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    let pad_x = if layout.compact { 10.0 } else { 12.0 };
    let mut notices = Vec::new();
    if let Some((_, text)) = local_tree_notice(model) {
        notices.push(ScreenNoticeLine::error(
            sanitize_display(&text, 600),
            NoticeDismiss::Notice(crate::app::ScreenNotice::Tree),
        ));
    }
    let truncated = model.screen_truncated();
    if truncated > 0 {
        let text = if model
            .open_workspace()
            .is_some_and(|open| open.selected_host() == crate::open_workspace::HostId::Local)
        {
            format!(
                "Showing the first {} folders; {} more are not listed.",
                crate::workspace_picker::MAX_PICKER_ENTRIES,
                truncated
            )
        } else {
            format!(
                "Showing the first {} entries; more are not listed.",
                crate::workspace_picker::MAX_PICKER_ENTRIES
            )
        };
        notices.push(ScreenNoticeLine {
            fill: theme::WARNING_TINT,
            tone: theme::WARNING,
            text,
            dismiss: None,
        });
    }
    notices.retain(ScreenNoticeLine::has_text);
    notices_ui(&mut area_ui, layout, pad_x, &notices, command);
    let list_rect = egui::Rect::from_min_max(
        egui::pos2(
            area.left() + (if layout.compact { 6.0 } else { 8.0 }),
            area_ui.cursor().top() + pad,
        ),
        egui::pos2(
            area.right() - (if layout.compact { 6.0 } else { 8.0 }),
            area.bottom() - pad,
        ),
    );
    let rows = model.screen_rows();
    let selection = model.screen_selection();
    let empty = model.screen_empty_text();
    tree_ui(ui, list_rect, rows.as_slice(), selection, empty, command);
}

fn tree_ui(
    ui: &mut Ui,
    list_rect: egui::Rect,
    rows: &[crate::app::ScreenRow],
    selection: Option<usize>,
    empty_text: Option<&str>,
    command: &mut Option<ScreenCommand>,
) {
    const ROW: f32 = OPEN_WORKSPACE_ROW_HEIGHT;
    if list_rect.height() < 1.0 {
        return;
    }
    let list_focus = picker_list_id();
    let root_key = rows.first().map(|row| row.path.clone());
    let scroll_id = egui::Id::unique("made-picker-last-selection");
    let previous = ui
        .ctx()
        .data(|data| data.get_temp::<(Option<usize>, usize, Option<String>)>(scroll_id));
    let current = (selection, rows.len(), root_key.clone());
    let changed = previous.as_ref() != Some(&current);
    let rerooted = previous
        .as_ref()
        .is_some_and(|previous| previous.2 != root_key);
    if changed {
        ui.ctx()
            .data_mut(|data| data.insert_temp(scroll_id, current));
    }
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            list_focus,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: false,
            },
        );
    });
    let list_response = ui.interact(list_rect, list_focus, Sense::click());
    if list_response.clicked() {
        list_response.request_focus();
    }
    list_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tree, true, "Folders"));
    let content_height = rows.len() as f32 * ROW;
    let mut list_ui = ui.new_child(UiBuilder::new().max_rect(list_rect));
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("made-picker-list")
        .auto_shrink([false, false])
        .max_height(list_rect.height());
    if rerooted {
        scroll = scroll.animated(false).vertical_scroll_offset(0.0);
    } else if changed {
        if let Some(selected) = selection {
            // Minimal reveal: keep the row and as many ancestors as fit.
            let offset = ui
                .ctx()
                .data(|data| data.get_temp::<f32>(egui::Id::unique("made-picker-offset")))
                .unwrap_or(0.0);
            let top = selected as f32 * ROW;
            let bottom = top + ROW;
            let max_offset = (content_height - list_rect.height()).max(0.0);
            let target = if top < offset {
                top
            } else if bottom > offset + list_rect.height() {
                bottom - list_rect.height()
            } else {
                offset
            };
            scroll = scroll
                .animated(false)
                .vertical_scroll_offset(target.clamp(0.0, max_offset));
        }
    }
    list_ui.spacing_mut().item_spacing.y = 0.0;
    let output = scroll.show_rows(&mut list_ui, ROW, rows.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for index in range {
            let Some(row) = rows.get(index) else {
                continue;
            };
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::hover());
            let response = ui.interact(
                rect,
                egui::Id::unique(("made-picker-row", index)),
                Sense::CLICK,
            );
            let fill_rect = rect.shrink2(egui::vec2(4.0, 1.0));
            let selected = selection == Some(index);
            let hovered = response.hovered();
            if selected {
                ui.painter()
                    .rect_filled(fill_rect, CornerRadius::same(6), theme::BG_SELECTED);
            } else if hovered {
                ui.painter()
                    .rect_filled(fill_rect, CornerRadius::same(6), theme::BG_HOVER);
            }
            let indent = 4.0 + row.depth as f32 * 14.0;
            theme::paint_disclosure(
                ui.painter(),
                egui::pos2(rect.left() + indent + 8.0, rect.center().y),
                row.expanded,
                if selected || hovered {
                    theme::TEXT_SECONDARY
                } else {
                    theme::TEXT_TERTIARY
                },
            );
            let text_left = rect.left() + 24.0 + row.depth as f32 * 14.0;
            theme::paint_ellipsized_centered(
                ui.painter(),
                text_left,
                rect.center().y,
                &row.name,
                FontId::proportional(theme::BODY_SIZE),
                if selected {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                },
                (rect.right() - text_left - 6.0).max(20.0),
            );
            let response =
                response.on_hover_ui(|ui| path_tooltip_ui(ui, &sanitize_display(&row.path, 900)));
            if response.double_clicked() {
                // The first click already toggled; a double-click toggles once.
            } else if response.clicked() {
                ui.memory_mut(|memory| memory.request_focus(list_focus));
                *command = Some(ScreenCommand::Toggle(index));
            }
        }
    });
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("made-picker-offset"),
            output.state.clamped_offset().y,
        )
    });
    if let (true, Some(text)) = (rows.is_empty(), empty_text) {
        let mut empty = ui.new_child(
            UiBuilder::new()
                .max_rect(list_rect)
                .layout(egui::Layout::left_to_right(Align::Min)),
        );
        empty.add_space(8.0);
        empty.label(theme::body(text));
    }
}

fn worktrees_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    head: f32,
    form_height: f32,
    rows_height: f32,
    command: &mut Option<ScreenCommand>,
) {
    const ROW: f32 = OPEN_WORKSPACE_ROW_HEIGHT;
    let Some(open) = model.open_workspace() else {
        return;
    };
    let can_create = open.new_worktree_available();
    let items = open.worktrees().to_vec();
    let selection = open.worktree_selection();
    let host = open.selected_host();
    let creating = model.screen_worktree_creating();
    let mut state = model
        .worktree_delete()
        .map(std::mem::take)
        .unwrap_or_default();
    let compact = layout.compact;
    let (pad_top, pad_bottom, pad_x) = if compact {
        (2.0, 2.0, 6.0)
    } else {
        (4.0, 6.0, 8.0)
    };
    let total = 1.0 + pad_top + head + form_height + rows_height + pad_bottom;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), total), Sense::hover());
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.top() + 0.5),
            egui::pos2(rect.right(), rect.top() + 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
    let head_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad_x + 4.0, rect.top() + 1.0 + pad_top),
        egui::vec2(rect.width() - 2.0 * pad_x, head),
    );
    let galley = ui.painter().layout_job(theme::section_job("WORKTREES"));
    let label_width = galley.size().x;
    ui.painter().galley(
        egui::pos2(
            head_rect.left(),
            head_rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        theme::TEXT_TERTIARY,
    );
    let count = items.len().to_string();
    let count_galley = ui.painter().layout_no_wrap(
        count,
        FontId::proportional(theme::SMALL_SIZE),
        theme::TEXT_TERTIARY,
    );
    let count_rect = egui::Rect::from_min_size(
        egui::pos2(
            head_rect.left() + label_width + 6.0,
            head_rect.center().y - 7.0,
        ),
        egui::vec2(count_galley.size().x + 10.0, 14.0),
    );
    ui.painter()
        .rect_filled(count_rect, CornerRadius::same(7), theme::BG_ELEVATED);
    ui.painter().galley(
        count_rect.center() - count_galley.size() / 2.0,
        count_galley,
        theme::TEXT_TERTIARY,
    );
    if can_create {
        // The header's right end, reached by Tab just before the list.
        let mut bar = ui.new_child(
            UiBuilder::new()
                .max_rect(egui::Rect::from_min_max(
                    egui::pos2(rect.right() - pad_x - 64.0, head_rect.top()),
                    egui::pos2(rect.right() - pad_x - 4.0, head_rect.bottom()),
                ))
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        let new = theme::icon_action(
            &mut bar,
            picker_control_id("new-worktree"),
            theme::IconGlyph::Plus,
            "New worktree",
            form_height > 0.0,
            24.0,
            theme::BG_CARD,
        );
        if new.activated {
            *command = Some(ScreenCommand::ToggleNewWorktree);
        }
    }
    if form_height > 0.0 {
        let form_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.left() + pad_x + 4.0,
                head_rect.bottom() + NEW_WORKTREE_FORM_GAP,
            ),
            egui::vec2(
                rect.width() - 2.0 * pad_x - 8.0,
                form_height - 2.0 * NEW_WORKTREE_FORM_GAP,
            ),
        );
        new_worktree_form_ui(model, ui, layout, form_rect, command);
    }
    let list_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad_x, head_rect.bottom() + form_height),
        egui::vec2(rect.width() - 2.0 * pad_x, rows_height),
    );
    let focus = worktree_list_id();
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
    // Read before the list registers: Tab takes the focus off it there, and the
    // selected row's trash must exist for Tab to reach it.
    let keyboard_in_list = ui.memory(|memory| memory.has_focus(focus));
    let list_response = ui.interact(list_rect, focus, Sense::click());
    if std::mem::take(&mut state.restore_focus) {
        list_response.request_focus();
    }
    list_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::List, true, "Worktrees"));
    let has_focus = list_response.has_focus();
    if has_focus {
        let (up, down, pick) = ui.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space),
            )
        });
        let current = selection.unwrap_or(0);
        let step = |from: usize, delta: isize| -> Option<usize> {
            let mut index = from as isize + delta;
            while index >= 0 && (index as usize) < items.len() {
                if !items[index as usize].missing {
                    return Some(index as usize);
                }
                index += delta;
            }
            None
        };
        if up {
            if let Some(next) = step(current, -1) {
                *command = Some(ScreenCommand::SelectWorktree(next));
            }
        } else if down {
            if let Some(next) = step(current, 1) {
                *command = Some(ScreenCommand::SelectWorktree(next));
            }
        } else if pick {
            if let Some(index) = selection {
                *command = Some(ScreenCommand::SelectWorktree(index));
            }
        } else if let Some(index) = selection {
            let delete = ui.input(|input| {
                input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                            if (*key == egui::Key::Delete && modifiers.is_none())
                                || (*key == egui::Key::Backspace && modifiers.mac_cmd)
                    )
                })
            });
            if delete {
                *command = Some(ScreenCommand::AskDeleteWorktree(index));
            }
        }
    }
    let mut list_ui = ui.new_child(UiBuilder::new().max_rect(list_rect));
    egui::ScrollArea::vertical()
        .id_salt("made-worktree-list")
        .auto_shrink([false, false])
        .max_height(rows_height)
        .min_scrolled_height(0.0)
        .show(&mut list_ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (index, item) in items.iter().enumerate() {
                let (row, _) =
                    ui.allocate_exact_size(egui::vec2(ui.available_width(), ROW), Sense::hover());
                let response = ui.interact(
                    row,
                    egui::Id::unique(("made-worktree-row", index)),
                    if item.missing {
                        Sense::hover()
                    } else {
                        Sense::CLICK
                    },
                );
                let fill_rect = row.shrink2(egui::vec2(4.0, 0.0));
                let selected = selection == Some(index);
                let pointer_in_row = ui
                    .input(|input| input.pointer.hover_pos())
                    .is_some_and(|at| row.contains(at) && ui.clip_rect().contains(at));
                // The main worktree, which is first, is never deleted.
                let deletable = index > 0;
                let confirming = deletable && state.confirming.as_ref() == Some(&item.path);
                let running = state.is_running(host, &item.path);
                let hovered = (response.hovered() && !item.missing)
                    || confirming
                    || (deletable && pointer_in_row);
                if selected {
                    ui.painter()
                        .rect_filled(fill_rect, CornerRadius::same(6), theme::BG_SELECTED);
                } else if hovered {
                    ui.painter()
                        .rect_filled(fill_rect, CornerRadius::same(6), theme::BG_HOVER);
                }
                if selected && has_focus {
                    response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
                }
                let color = if item.missing {
                    theme::TEXT_DISABLED
                } else if selected {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                };
                let icon = egui::Rect::from_min_size(
                    egui::pos2(fill_rect.left() + 8.0, row.center().y - 8.0),
                    egui::Vec2::splat(16.0),
                );
                theme::paint_icon(
                    ui.painter(),
                    icon,
                    if index == 0 {
                        theme::IconGlyph::GitRepository
                    } else {
                        theme::IconGlyph::LinkedWorktree
                    },
                    if selected {
                        theme::TEXT_PRIMARY
                    } else {
                        theme::TEXT_TERTIARY
                    },
                );
                let pills = counts_pills(&item.counts);
                let pills_w = if pills.is_empty() {
                    0.0
                } else {
                    pills_width(ui, &pills)
                };
                // The right end holds the trash, the confirmation or the busy
                // mark; the pills keep their place beside it.
                let slot = egui::Rect::from_min_max(
                    egui::pos2(fill_rect.right() - 24.0, row.top()),
                    fill_rect.right_bottom(),
                );
                let pills_right = slot.left() - 4.0;
                let right = if confirming {
                    slot.right() - 2.0 * 24.0 - 2.0 - 8.0
                } else {
                    pills_right - pills_w - if pills.is_empty() { 0.0 } else { 8.0 }
                };
                let path = sanitize_display(&item.path.display().to_string(), 900);
                let text_left = icon.right() + 8.0;
                let label = if confirming {
                    None
                } else if item.missing {
                    Some("missing".to_owned())
                } else {
                    item.label.as_ref().map(|label| sanitize_display(label, 80))
                };
                let label_width = label.as_ref().map_or(0.0, |label| {
                    ui.painter()
                        .layout_no_wrap(
                            label.clone(),
                            FontId::monospace(10.5),
                            theme::TEXT_TERTIARY,
                        )
                        .size()
                        .x
                        + 8.0
                });
                let text = if confirming {
                    let name = item.path.file_name().unwrap_or(item.path.as_os_str());
                    format!("Delete {}?", sanitize_display(&name.to_string_lossy(), 120))
                } else {
                    path.clone()
                };
                let width = (right - text_left - label_width).max(40.0);
                let text_color = if confirming {
                    theme::TEXT_PRIMARY
                } else {
                    color
                };
                let font = FontId::proportional(theme::BODY_SIZE);
                // The question sits right beside its check and x.
                let path_galley = if confirming {
                    let galley = ui
                        .painter()
                        .layout_job(theme::ellipsized_job(text, font, text_color, width));
                    let left = (right - galley.size().x).max(text_left);
                    ui.painter().galley(
                        egui::pos2(left, row.center().y - galley.size().y / 2.0),
                        galley.clone(),
                        text_color,
                    );
                    galley
                } else {
                    theme::paint_ellipsized_centered(
                        ui.painter(),
                        text_left,
                        row.center().y,
                        text,
                        font,
                        text_color,
                        width,
                    )
                };
                if let Some(label) = &label {
                    ui.painter().text(
                        egui::pos2(text_left + path_galley.size().x + 8.0, row.center().y),
                        Align2::LEFT_CENTER,
                        label,
                        FontId::monospace(10.5),
                        theme::TEXT_TERTIARY,
                    );
                }
                if !pills.is_empty() && !confirming {
                    paint_pills(ui, pills_right - pills_w, row.center().y, &pills);
                }
                let mut name = if confirming {
                    format!("Delete the worktree {path}, with its ignored files. Its branch stays.")
                } else {
                    path.clone()
                };
                if let Some(label) = &label {
                    name.push_str(&format!(" ({label})"));
                }
                if let Some(summary) = counts_summary(&item.counts) {
                    name.push_str(&format!(" — {summary}"));
                }
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::ListItem,
                        !item.missing,
                        selected,
                        name.clone(),
                    )
                });
                let response = response.on_hover_ui(|ui| {
                    tooltip::begin(ui);
                    if confirming {
                        tooltip::title(ui, "Delete this worktree?", |ui, icon| {
                            let glyph = theme::IconGlyph::Trash;
                            theme::paint_icon(ui.painter(), icon, glyph, theme::ERROR);
                        });
                    }
                    tooltip::path(ui, &path);
                    if confirming {
                        tooltip::warning(ui, "Its ignored files are deleted too");
                        tooltip::note(ui, "Its branch stays");
                    } else if item.missing {
                        tooltip::warning(ui, "Folder missing or not readable");
                    } else if let Some(label) = &label {
                        tooltip::branch(ui, label);
                    }
                    changes_tooltip_line(ui, &pills);
                });
                let check = slot.translate(egui::vec2(-26.0, 0.0));
                let show_trash = deletable
                    && !running
                    && !confirming
                    && !state.is_busy()
                    && (pointer_in_row
                        || (keyboard_in_list && selected)
                        || ui.memory(|memory| memory.has_focus(worktree_trash_id(index))));
                let row_id = egui::Id::unique(("made-worktree-buttons", &item.path));
                let trash_reveal = row_button_reveal(ui, row_id.with("trash"), show_trash);
                let confirm_reveal = row_button_reveal(ui, row_id.with("confirm"), confirming);
                if !show_trash {
                    fade_row_glyph(ui, slot, theme::IconGlyph::Trash, trash_reveal);
                }
                if !confirming {
                    fade_row_glyph(ui, check, theme::IconGlyph::Check, confirm_reveal);
                    fade_row_glyph(ui, slot, theme::IconGlyph::Close, confirm_reveal);
                }
                if running {
                    ui.put(
                        egui::Rect::from_center_size(slot.center(), egui::vec2(14.0, 14.0)),
                        egui::Spinner::new().size(12.0).color(theme::ACCENT),
                    );
                } else if confirming {
                    // Left to right, so Tab goes from check to x.
                    let confirmed = armed_row_button(
                        ui,
                        RowButton {
                            id: worktree_confirm_id("confirm"),
                            rect: check,
                            glyph: theme::IconGlyph::Check,
                            name: "Confirm delete",
                            tooltip: None,
                            tone: theme::ACCENT,
                            enabled: !creating,
                            reveal: confirm_reveal,
                        },
                        &item.path,
                        &mut state.arming,
                    );
                    let cancelled = row_button(
                        ui,
                        RowButton {
                            id: worktree_confirm_id("cancel"),
                            rect: slot,
                            glyph: theme::IconGlyph::Close,
                            name: "Cancel",
                            tooltip: None,
                            tone: theme::ERROR,
                            enabled: true,
                            reveal: confirm_reveal,
                        },
                    );
                    if std::mem::take(&mut state.focus_pending) {
                        ui.memory_mut(|memory| {
                            memory.request_focus(worktree_confirm_id("confirm"));
                        });
                        ui.scroll_to_rect(row, None);
                    }
                    if confirmed {
                        *command = Some(ScreenCommand::AnswerDeleteWorktree(true));
                    } else if cancelled {
                        *command = Some(ScreenCommand::AnswerDeleteWorktree(false));
                    }
                } else if show_trash
                    && row_button(
                        ui,
                        RowButton {
                            id: worktree_trash_id(index),
                            rect: slot,
                            glyph: theme::IconGlyph::Trash,
                            name: &format!("Delete worktree {path}"),
                            tooltip: None,
                            tone: theme::ERROR,
                            enabled: true,
                            reveal: trash_reveal,
                        },
                    )
                {
                    *command = Some(ScreenCommand::AskDeleteWorktree(index));
                }
                if response.clicked() && !item.missing && !confirming {
                    ui.memory_mut(|memory| memory.request_focus(focus));
                    *command = Some(ScreenCommand::SelectWorktree(index));
                }
            }
        });
    if let Some(slot) = model.worktree_delete() {
        *slot = state;
    }
}

/// Space between the New worktree form and the header above it, and between
/// the form and the rows below it.
const NEW_WORKTREE_FORM_GAP: f32 = 4.0;

/// Space between the New worktree form's border and its controls.
const NEW_WORKTREE_FORM_PAD: f32 = 10.0;

/// The height of a label of the New worktree form.
const NEW_WORKTREE_LABEL_HEIGHT: f32 = 14.0;

/// The height of the reason line under a refused name.
const NEW_WORKTREE_REASON_HEIGHT: f32 = 16.0;

/// Height of the New worktree form for `layout`, with the space around it and
/// without a reason line.
fn new_worktree_form_base_height(layout: &Layout) -> f32 {
    2.0 * (NEW_WORKTREE_FORM_GAP + NEW_WORKTREE_FORM_PAD)
        + NEW_WORKTREE_LABEL_HEIGHT
        + 4.0
        + NEW_WORKTREE_FIELD_HEIGHT
        + 8.0
        + layout.button_height
}

/// The New worktree form's height inside the Worktrees section, 0 when it is
/// closed: a row of fields, a row with the path and the actions, and a reason
/// line under the name when it is refused.
fn new_worktree_form_height(model: &mut AppModel, layout: &Layout) -> f32 {
    match model.worktree_create() {
        Some(create) if create.is_open() => {
            new_worktree_form_base_height(layout)
                + if create.name_problem().is_some() {
                    NEW_WORKTREE_REASON_HEIGHT
                } else {
                    0.0
                }
        }
        _ => 0.0,
    }
}

/// The ids of the New worktree form's controls.
pub fn new_worktree_control_id(control: &str) -> egui::Id {
    egui::Id::unique(("made-new-worktree", control))
}

fn new_worktree_form_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    rect: egui::Rect,
    command: &mut Option<ScreenCommand>,
) {
    let path = model.screen_new_worktree_path();
    let Some(create) = model.worktree_create() else {
        return;
    };
    let busy = create.is_busy();
    let can_create = create.can_create();
    let problem = create.name_problem();
    let base = create.base.clone();
    let branches = create.branches.clone();
    let focus_pending = std::mem::take(&mut create.focus_pending);
    let mut name = create.name.clone();
    ui.painter()
        .rect_filled(rect, CornerRadius::same(8), theme::BG_HEADER);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, theme::BORDER),
        egui::StrokeKind::Inside,
    );
    let gap = 12.0;
    let inner = rect.shrink2(egui::vec2(12.0, NEW_WORKTREE_FORM_PAD));
    let half = ((inner.width() - gap) / 2.0).max(80.0);
    let name_width = half.min(NEW_WORKTREE_NAME_WIDTH);
    let base_width = half.min(NEW_WORKTREE_BASE_WIDTH);
    // The controls keep together in the middle of a wide form.
    let column = egui::Rect::from_center_size(
        inner.center(),
        egui::vec2(name_width + gap + base_width, inner.height()),
    );
    let mut form = ui.new_child(
        UiBuilder::new()
            .max_rect(column)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    // A focused field shows the accent border, not the white one.
    form.visuals_mut().selection.stroke = Stroke::new(1.0, theme::ACCENT);
    // Both labels share one line and both controls the next.
    let label_line = |left: f32, width: f32| {
        egui::Rect::from_min_size(
            egui::pos2(left, column.top()),
            egui::vec2(width, NEW_WORKTREE_LABEL_HEIGHT),
        )
    };
    let field_top = column.top() + NEW_WORKTREE_LABEL_HEIGHT + 4.0;
    let below_label = |left: f32, width: f32, height: f32| {
        egui::Rect::from_min_size(egui::pos2(left, field_top), egui::vec2(width, height))
    };
    let base_label = |base: &crate::worktree::WorktreeBase| match base {
        crate::worktree::WorktreeBase::Local { name } => sanitize_display(name, 120),
        crate::worktree::WorktreeBase::Remote { remote, name } => {
            sanitize_display(&format!("{remote}/{name}"), 120)
        }
    };
    let line_layout = egui::Layout::left_to_right(Align::Center);
    form.scope_builder(
        UiBuilder::new()
            .max_rect(label_line(column.left(), name_width))
            .layout(line_layout),
        |ui| ui.label(theme::micro("Branch")),
    );
    form.scope_builder(
        UiBuilder::new().max_rect(below_label(
            column.left(),
            name_width,
            NEW_WORKTREE_FIELD_HEIGHT,
        )),
        |ui| {
            let response = ui.add_enabled(
                !busy,
                egui::TextEdit::singleline(&mut name)
                    .id(new_worktree_control_id("name"))
                    .hint_text("new-branch")
                    .desired_width(name_width)
                    .min_size(egui::vec2(name_width, NEW_WORKTREE_FIELD_HEIGHT))
                    .align(egui::Align2::LEFT_CENTER)
                    .margin(egui::Margin::symmetric(8, 4)),
            );
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Branch"));
            if focus_pending {
                response.request_focus();
            }
            if response.changed() {
                *command = Some(ScreenCommand::NewWorktreeName(name.clone()));
            }
            if response.lost_focus() {
                let (enter, escape) = ui.input(|input| {
                    (
                        input.key_pressed(egui::Key::Enter),
                        input.key_pressed(egui::Key::Escape),
                    )
                });
                if enter && can_create {
                    *command = Some(ScreenCommand::CreateWorktree);
                } else if escape && !busy {
                    *command = Some(ScreenCommand::CloseNewWorktree);
                }
            }
        },
    );
    if let Some(problem) = &problem {
        form.scope_builder(
            UiBuilder::new()
                .max_rect(
                    below_label(column.left(), column.width(), NEW_WORKTREE_REASON_HEIGHT)
                        .translate(egui::vec2(0.0, NEW_WORKTREE_FIELD_HEIGHT)),
                )
                .layout(line_layout),
            |ui| {
                ui.label(
                    RichText::new(problem)
                        .font(FontId::proportional(theme::SECTION_SIZE))
                        .color(theme::ERROR),
                )
            },
        );
    }
    let base_left = column.left() + name_width + gap;
    form.scope_builder(
        UiBuilder::new()
            .max_rect(label_line(base_left, base_width))
            .layout(line_layout),
        |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(theme::micro("From"));
            if branches == crate::app::WorktreeBranches::Loading {
                ui.add(egui::Spinner::new().size(10.0).color(theme::ACCENT));
            }
        },
    );
    form.scope_builder(
        UiBuilder::new().max_rect(below_label(
            base_left,
            base_width,
            NEW_WORKTREE_FIELD_HEIGHT,
        )),
        |ui| {
            let selected = base
                .as_ref()
                .map_or_else(|| "Choose a branch".to_owned(), base_label);
            ui.add_enabled_ui(
                !busy && matches!(branches, crate::app::WorktreeBranches::Ready(_)),
                |ui| {
                    ui.spacing_mut().interact_size.y = NEW_WORKTREE_FIELD_HEIGHT;
                    let combo = egui::ComboBox::from_id_salt(new_worktree_control_id("from"))
                        .selected_text(selected.as_str())
                        .truncate()
                        .width(base_width)
                        .height(240.0)
                        .show_ui(ui, |ui| {
                            let crate::app::WorktreeBranches::Ready(list) = &branches else {
                                return;
                            };
                            let mut choices: Vec<crate::worktree::WorktreeBase> = list
                                .locals
                                .iter()
                                .map(|branch| crate::worktree::WorktreeBase::Local {
                                    name: branch.name.clone(),
                                })
                                .collect();
                            let locals = choices.len();
                            let mut remotes: Vec<_> = list.remotes.iter().collect();
                            remotes.sort_by(|a, b| (&a.remote, &a.name).cmp(&(&b.remote, &b.name)));
                            choices.extend(remotes.into_iter().map(|branch| {
                                crate::worktree::WorktreeBase::Remote {
                                    remote: branch.remote.clone(),
                                    name: branch.name.clone(),
                                }
                            }));
                            for (index, choice) in choices.into_iter().enumerate() {
                                if index == 0 && locals > 0 {
                                    ui.label(theme::micro("LOCAL"));
                                }
                                if index == locals {
                                    if locals > 0 {
                                        ui.separator();
                                    }
                                    ui.label(theme::micro("REMOTE"));
                                }
                                let chosen = base.as_ref() == Some(&choice);
                                if ui.selectable_label(chosen, base_label(&choice)).clicked() {
                                    *command = Some(ScreenCommand::NewWorktreeBase(choice));
                                }
                            }
                        });
                    combo.response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "From")
                    });
                    combo.response.on_hover_text(&selected);
                },
            );
        },
    );
    // `Path` and its value at the left, `Cancel` and `Create` at the right,
    // on the form's last line. `Create` is added first, so Tab still reaches
    // it first.
    let line = egui::Rect::from_min_max(
        egui::pos2(column.left(), column.bottom() - layout.button_height),
        column.max,
    );
    let mut actions = form.new_child(
        UiBuilder::new()
            .max_rect(line)
            .layout(egui::Layout::right_to_left(Align::Center)),
    );
    actions.spacing_mut().item_spacing.x = 8.0;
    let create = theme::primary_action(
        &mut actions,
        new_worktree_control_id("create"),
        "Create",
        layout.button_height,
        can_create,
        theme::BG_HEADER,
    );
    if create.activated && can_create {
        *command = Some(ScreenCommand::CreateWorktree);
    }
    let cancel = theme::secondary_action(
        &mut actions,
        new_worktree_control_id("cancel"),
        "Cancel",
        layout.button_height,
        !busy,
        theme::BG_HEADER,
    );
    if cancel.activated && !busy {
        *command = Some(ScreenCommand::CloseNewWorktree);
    }
    if busy {
        actions.add(egui::Spinner::new().size(12.0).color(theme::ACCENT));
    }
    let path_rect = egui::Rect::from_min_max(
        line.min,
        egui::pos2(
            (actions.min_rect().left() - 12.0).max(line.left()),
            line.bottom(),
        ),
    );
    let mut path_ui = form.new_child(
        UiBuilder::new()
            .max_rect(path_rect)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    path_ui.spacing_mut().item_spacing.x = 8.0;
    path_ui.label(theme::micro("Path"));
    let shown = path.map_or_else(
        || "—".to_owned(),
        |path| sanitize_display(&path.display().to_string(), 900),
    );
    let path_font = FontId::monospace(11.0);
    let path_width = path_ui.available_width();
    let text = middle_ellipsized(&path_ui, &shown, &path_font, path_width);
    path_ui
        .label(
            RichText::new(text)
                .font(path_font)
                .color(theme::TEXT_SECONDARY),
        )
        .on_hover_ui(|ui| path_tooltip_ui(ui, &shown));
}

/// The widest the New worktree `Branch` field grows.
const NEW_WORKTREE_NAME_WIDTH: f32 = 260.0;

/// The widest the New worktree `From` control grows.
const NEW_WORKTREE_BASE_WIDTH: f32 = 220.0;

/// The height of the New worktree `Branch` field and `From` control.
const NEW_WORKTREE_FIELD_HEIGHT: f32 = 26.0;

/// Space between launch buttons and between their lines.
const LAUNCH_BUTTON_GAP: f32 = 6.0;

/// How the launch buttons share the footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LaunchForm {
    /// All on one line.
    Line,
    /// On two lines, with this many on the first.
    TwoLines(usize),
    /// On one line, the programs as icons.
    Icons,
}

impl LaunchForm {
    fn height(self, compact: bool) -> f32 {
        let (target_row, gap, button_row, top, bottom) = launch_area_metrics(compact);
        let second = match self {
            Self::TwoLines(_) => LAUNCH_BUTTON_GAP + button_row,
            Self::Line | Self::Icons => 0.0,
        };
        1.0 + top + target_row + gap + button_row + second + bottom
    }

    /// Whether the button of `kind` shows only its icon.
    fn hides_label(self, kind: crate::open_workspace::LaunchKind) -> bool {
        self == Self::Icons && kind != crate::open_workspace::LaunchKind::Terminal
    }
}

/// The form for a footer `width` wide that can be `room` tall. It follows from
/// the window and the detected programs alone, so the buttons keep it while
/// the user browses.
fn launch_form(model: &AppModel, ui: &Ui, compact: bool, width: f32, room: f32) -> LaunchForm {
    let (_, _, button_row, _, _) = launch_area_metrics(compact);
    let widths: Vec<f32> = model
        .open_workspace()
        .map(|open| open.launch_buttons())
        .unwrap_or_default()
        .iter()
        .map(|button| theme::launch_button_width(ui, button.kind.label(), button_row, false))
        .collect();
    let fits = |line: &[f32]| launch_line_width(line) <= width;
    if fits(&widths) {
        return LaunchForm::Line;
    }
    let half = widths.len().div_ceil(2);
    let first = (half..widths.len()).find(|first| fits(&widths[*first..]));
    match first {
        Some(first)
            if fits(&widths[..first]) && LaunchForm::TwoLines(first).height(compact) <= room =>
        {
            LaunchForm::TwoLines(first)
        }
        _ => LaunchForm::Icons,
    }
}

fn launch_line_width(widths: &[f32]) -> f32 {
    widths.iter().sum::<f32>() + LAUNCH_BUTTON_GAP * widths.len().saturating_sub(1) as f32
}

fn launch_bar_ui(
    model: &mut AppModel,
    ui: &mut Ui,
    layout: &Layout,
    pad_x: f32,
    form: LaunchForm,
    command: &mut Option<ScreenCommand>,
) {
    let compact = layout.compact;
    let (target_row, gap, button_row, top, _) = launch_area_metrics(compact);
    let height = form.height(compact);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.top() + 0.5),
            egui::pos2(rect.right(), rect.top() + 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
    let Some(open) = model.open_workspace() else {
        return;
    };
    let target_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad_x, rect.top() + 1.0 + top),
        egui::vec2(rect.width() - 2.0 * pad_x, target_row),
    );
    let path = open
        .effective_launch_path()
        .map(|path| sanitize_display(&path.display().to_string(), 900));
    let indicator = open.git_indicator();
    let pills_counts = match open.git_state() {
        Some(crate::open_workspace::GitState::Repository { counts, .. })
            if !open.worktrees_shown() =>
        {
            *counts
        }
        _ => crate::open_workspace::CountsState::Pending,
    };
    let buttons = open.launch_buttons();

    // Target row, left-aligned at the content inset: `Launch in`, git
    // indicator, path, pills.
    let center_y = target_rect.center().y;
    let label_galley = ui.painter().layout_no_wrap(
        "Launch in".to_owned(),
        FontId::proportional(theme::META_SIZE),
        theme::TEXT_TERTIARY,
    );
    let mut x = target_rect.left();
    ui.painter().galley(
        egui::pos2(x, center_y - label_galley.size().y / 2.0),
        label_galley.clone(),
        theme::TEXT_TERTIARY,
    );
    x += label_galley.size().x + 8.0;
    let mut pills = counts_pills(&pills_counts);
    let summary = counts_summary(&pills_counts);
    let path_font = FontId::monospace(11.0);
    let indicator_width = if indicator { 16.0 + 8.0 } else { 0.0 };
    let path_natural = path.as_ref().map_or(0.0, |path| {
        ui.painter()
            .layout_no_wrap(path.clone(), path_font.clone(), theme::TEXT_PRIMARY)
            .size()
            .x
    });
    let available = target_rect.right() - x - indicator_width;
    // The path shortens first; pills that still do not fit hide from the end.
    let min_path = path_natural.min(160.0);
    let mut hidden: Vec<(made_remote::git::PillKind, usize)> = Vec::new();
    while !pills.is_empty() && available - (pills_width(ui, &pills) + 8.0) < min_path {
        if let Some(pill) = pills.pop() {
            hidden.insert(0, pill);
        }
    }
    let pills_space = if pills.is_empty() {
        0.0
    } else {
        pills_width(ui, &pills) + 8.0
    };
    if indicator {
        let icon =
            egui::Rect::from_min_size(egui::pos2(x, center_y - 8.0), egui::Vec2::splat(16.0));
        theme::paint_icon(
            ui.painter(),
            icon,
            theme::IconGlyph::GitRepository,
            theme::TEXT_SECONDARY,
        );
        let mut name = "Git repository".to_owned();
        if !hidden.is_empty() {
            let parts: Vec<String> = hidden
                .iter()
                .map(|(kind, count)| format!("{count} {}", kind.label()))
                .collect();
            name = format!("Git repository — {}", parts.join(" · "));
        }
        let response = ui.interact(icon, picker_control_id("git-indicator"), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name.clone()));
        response.on_hover_ui(|ui| {
            tooltip::begin(ui);
            tooltip::title(ui, "Git repository", |ui, icon| {
                let glyph = theme::IconGlyph::GitRepository;
                theme::paint_icon(ui.painter(), icon, glyph, theme::TEXT_SECONDARY);
            });
            changes_tooltip_line(ui, &hidden);
        });
        x = icon.right() + 8.0;
    }
    let path_width = (target_rect.right() - x - pills_space).max(0.0);
    if let Some(path) = &path {
        let shown = middle_ellipsized(ui, path, &path_font, path_width);
        let galley = ui
            .painter()
            .layout_no_wrap(shown, path_font.clone(), theme::TEXT_PRIMARY);
        let path_rect = egui::Rect::from_min_size(
            egui::pos2(x, center_y - galley.size().y / 2.0),
            egui::vec2(galley.size().x.min(path_width), galley.size().y),
        );
        ui.painter()
            .with_clip_rect(path_rect.expand2(egui::vec2(0.0, 2.0)))
            .galley(path_rect.min, galley, theme::TEXT_PRIMARY);
        let response = ui.interact(path_rect, picker_control_id("launch-path"), Sense::hover());
        let name = format!("Launch in {path}");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name.clone()));
        response.on_hover_ui(|ui| path_tooltip_ui(ui, path));
        x = path_rect.right() + 8.0;
    } else {
        ui.painter().text(
            egui::pos2(x, center_y),
            Align2::LEFT_CENTER,
            "No folder yet",
            FontId::proportional(theme::META_SIZE),
            theme::TEXT_TERTIARY,
        );
    }
    if !pills.is_empty() {
        let pills_rect = egui::Rect::from_min_size(
            egui::pos2(x, center_y - PILL_HEIGHT / 2.0),
            egui::vec2(pills_width(ui, &pills), PILL_HEIGHT),
        );
        paint_pills(ui, x, center_y, &pills);
        let response = ui.interact(
            pills_rect,
            picker_control_id("launch-pills"),
            Sense::hover(),
        );
        if let Some(summary) = summary {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Label, true, summary.clone())
            });
            response.on_hover_ui(|ui| {
                tooltip::begin(ui);
                changes_tooltip_line(ui, &pills);
            });
        }
    }

    let ids: Vec<egui::Id> = buttons
        .iter()
        .map(|button| launch_button_id(button.kind))
        .collect();
    let focused = ui.ctx().memory(|memory| memory.focused());
    if let Some(index) = focused.and_then(|focused| ids.iter().position(|id| *id == focused)) {
        let step = ui.input(|input| {
            if input.key_pressed(egui::Key::ArrowRight) {
                1
            } else if input.key_pressed(egui::Key::ArrowLeft) {
                -1
            } else {
                0
            }
        });
        if step != 0 {
            let next = (index as isize + step).clamp(0, ids.len() as isize - 1) as usize;
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(ids[next]));
        }
    }
    // Button lines: centered in the footer, Terminal first; the path never
    // moves them.
    let split = match form {
        LaunchForm::TwoLines(first) => first.min(buttons.len()),
        LaunchForm::Line | LaunchForm::Icons => buttons.len(),
    };
    let (first, second) = buttons.split_at(split);
    let mut line_top = target_rect.bottom() + gap;
    for line in [first, second] {
        let widths: Vec<f32> = line
            .iter()
            .map(|button| {
                theme::launch_button_width(
                    ui,
                    button.kind.label(),
                    button_row,
                    form.hides_label(button.kind),
                )
            })
            .collect();
        let total = launch_line_width(&widths);
        let left = ((rect.center().x - total / 2.0).round()).max(rect.left() + pad_x);
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(egui::Rect::from_min_size(
                    egui::pos2(left, line_top),
                    egui::vec2((rect.right() - pad_x - left).max(total), button_row),
                ))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        row.spacing_mut().item_spacing.x = LAUNCH_BUTTON_GAP;
        for button in line {
            launch_button_ui(&mut row, button, form, button_row, path.as_deref(), command);
        }
        line_top += button_row + LAUNCH_BUTTON_GAP;
    }
}

fn launch_button_ui(
    row: &mut Ui,
    button: &crate::open_workspace::LaunchButton,
    form: LaunchForm,
    height: f32,
    path: Option<&str>,
    command: &mut Option<ScreenCommand>,
) {
    let id = launch_button_id(button.kind);
    row.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: true,
                vertical_arrows: false,
                escape: false,
            },
        );
    });
    let leading = match button.kind {
        crate::open_workspace::LaunchKind::Terminal => {
            theme::MenuLeading::Glyph(theme::IconGlyph::Terminal)
        }
        crate::open_workspace::LaunchKind::Tui(tui) => mark_leading(tui.descriptor().mark),
    };
    let label = button.kind.label();
    let tooltip = |ui: &mut Ui| {
        tooltip::begin(ui);
        let title = match (button.disabled_reason, path) {
            (None, Some(_)) => format!("Open {label}"),
            _ => label.to_owned(),
        };
        tooltip::title(ui, &title, |ui, icon| match button.kind {
            crate::open_workspace::LaunchKind::Terminal => {
                let glyph = theme::IconGlyph::Terminal;
                theme::paint_icon(ui.painter(), icon, glyph, theme::TEXT_SECONDARY);
            }
            crate::open_workspace::LaunchKind::Tui(tui) => {
                tooltip::paint_mark(ui, icon, tui.descriptor().mark);
            }
        });
        if let Some(reason) = button.disabled_reason {
            tooltip::warning(ui, reason);
        } else if let Some(path) = path {
            tooltip::path(ui, path);
            if button.kind == crate::open_workspace::LaunchKind::Terminal {
                tooltip::note(ui, "Cmd/Ctrl+Enter");
            }
        }
    };
    let action = theme::launch_action(
        row,
        id,
        leading,
        theme::LaunchLabel {
            text: button.kind.label(),
            icon_only: form.hides_label(button.kind),
        },
        height,
        button.enabled,
        tooltip,
    );
    if action.activated {
        *command = Some(ScreenCommand::Launch(button.kind));
    }
}

/// Keys of the screen that no control took. While the folder side is hidden,
/// none acts on it.
fn screen_keyboard(
    model: &AppModel,
    ui: &mut Ui,
    (folder_shown, sessions_shown): (bool, bool),
    command: &mut Option<ScreenCommand>,
) {
    let ctx = ui.ctx().clone();
    let focused = ctx.memory(|memory| memory.focused());
    let field_escape =
        ctx.data_mut(|data| data.remove_temp::<bool>(field_escape_id()).unwrap_or(false));
    let text_focused = focused.is_some_and(|id| {
        id == picker_path_id()
            || id == crate::recent_sessions_view::session_filter_id()
            || id == ssh_field_id("screen-prompt")
            || [
                crate::ssh_servers::HostField::Name,
                crate::ssh_servers::HostField::Host,
                crate::ssh_servers::HostField::User,
                crate::ssh_servers::HostField::Port,
                crate::ssh_servers::HostField::KeyFile,
                crate::ssh_servers::HostField::Directory,
            ]
            .into_iter()
            .any(|field| host_form_field_id(field) == id)
    });
    let tree_keys = folder_shown && (focused.is_none() || focused == Some(picker_list_id()));
    // Backspace belongs to folder navigation: the tree and its Up/Refresh
    // toolbar, never the host bar, launch bar or other controls.
    let folder_keys = tree_keys
        || focused
            .is_some_and(|id| id == picker_control_id("up") || id == picker_control_id("refresh"));
    let events = ctx.input(|input| input.events.clone());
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
        if key == egui::Key::Enter && modifiers.command {
            // Terminal is the Cmd/Ctrl+Enter target, even over a focused
            // launch button; a text field or another action owning this Enter
            // (Navigate, Save, a prompt or consent answer) is left alone.
            let free = command.is_none() || matches!(command, Some(ScreenCommand::Launch(_)));
            if folder_shown && !text_focused && free {
                *command = Some(ScreenCommand::Launch(
                    crate::open_workspace::LaunchKind::Terminal,
                ));
            }
            continue;
        }
        if key == egui::Key::Escape {
            if field_escape
                || text_focused
                || egui::Popup::is_any_open(&ctx)
                || overflow_list_shown(&ctx)
            {
                continue;
            }
            if let Some(dismiss) = focused
                .and_then(|focused| NoticeDismiss::ALL.into_iter().find(|d| d.id() == focused))
            {
                // Escape on a dismiss control closes only its notice.
                *command = Some(dismiss.command());
            } else if sessions_shown && model.screen_session_confirming() {
                *command = Some(ScreenCommand::AnswerDeleteSession(false));
            } else if folder_shown && model.screen_worktree_confirming().is_some() {
                *command = Some(ScreenCommand::AnswerDeleteWorktree(false));
            } else if folder_shown
                && model.screen_worktree_creating()
                && model.screen_new_worktree_open()
            {
                // The form stays while git creates the worktree.
            } else if folder_shown && model.screen_new_worktree_open() {
                *command = Some(ScreenCommand::CloseNewWorktree);
            } else if model.screen_form().is_some() {
                *command = Some(ScreenCommand::CancelForm);
            } else {
                *command = Some(ScreenCommand::Close);
            }
            continue;
        }
        if key == egui::Key::Backspace && folder_keys && command.is_none() {
            *command = Some(ScreenCommand::Up);
            continue;
        }
        if !tree_keys || command.is_some() {
            continue;
        }
        *command = match key {
            egui::Key::ArrowDown => Some(ScreenCommand::Move(1)),
            egui::Key::ArrowUp => Some(ScreenCommand::Move(-1)),
            egui::Key::ArrowRight => Some(ScreenCommand::Expand),
            egui::Key::ArrowLeft => Some(ScreenCommand::Collapse),
            egui::Key::Enter => Some(ScreenCommand::ToggleSelected),
            _ => None,
        };
    }
}

fn apply_screen_command(model: &mut AppModel, ui: &Ui, command: Option<ScreenCommand>) {
    let Some(command) = command else {
        return;
    };
    match command {
        ScreenCommand::Up => model.screen_up(),
        ScreenCommand::Refresh => model.screen_refresh(),
        ScreenCommand::Toggle(index) => model.screen_toggle(index),
        ScreenCommand::SelectHost(host) => model.screen_select_host(host),
        ScreenCommand::AddHost => model.screen_add_host(),
        ScreenCommand::EditHost(id) => model.screen_edit_host(id),
        ScreenCommand::TestHost(id) => model.screen_test_host(id),
        ScreenCommand::RemoveHost(id) => model.screen_request_remove(id),
        ScreenCommand::SelectWorktree(index) => {
            model.screen_select_worktree(index);
        }
        ScreenCommand::AskDeleteWorktree(index) => {
            model.screen_ask_delete_worktree(index);
        }
        ScreenCommand::AnswerDeleteWorktree(confirm) => {
            model.screen_answer_delete_worktree(confirm);
        }
        ScreenCommand::ToggleNewWorktree => model.screen_toggle_new_worktree(),
        ScreenCommand::CloseNewWorktree => model.screen_close_new_worktree(),
        ScreenCommand::CreateWorktree => model.screen_create_worktree(),
        ScreenCommand::NewWorktreeName(name) => model.screen_set_new_worktree_name(&name),
        ScreenCommand::NewWorktreeBase(base) => model.screen_set_new_worktree_base(base),
        ScreenCommand::Launch(kind) => model.screen_launch(kind),
        ScreenCommand::Navigate(text) => {
            if model.screen_navigate(&text).is_ok() {
                ui.ctx()
                    .memory_mut(|memory| memory.surrender_focus(picker_path_id()));
            }
        }
        ScreenCommand::Move(delta) => model.screen_move(delta),
        ScreenCommand::Expand => model.screen_expand(),
        ScreenCommand::Collapse => model.screen_collapse(),
        ScreenCommand::ToggleSelected => model.screen_toggle_selected(),
        ScreenCommand::ShowSessions(shown) => model.screen_show_sessions(shown),
        ScreenCommand::OpenSession(index) => model.screen_open_session(index),
        ScreenCommand::AskDeleteSession(index) => {
            model.screen_ask_delete_session(index);
        }
        ScreenCommand::AnswerDeleteSession(confirm) => {
            model.screen_answer_delete_session(confirm);
        }
        ScreenCommand::SaveForm => {
            model.screen_save_form();
        }
        ScreenCommand::CancelForm => model.screen_cancel_form(),
        ScreenCommand::Removal(confirm) => model.screen_answer_removal(confirm),
        ScreenCommand::Prompt(accept) => model.screen_answer_prompt(accept),
        ScreenCommand::Consent(approve) => model.screen_answer_consent(approve),
        ScreenCommand::ForgetHostKey => {
            if let Err(error) = model.forget_selected_ssh_host_key() {
                model.set_ssh_notice(error);
            }
        }
        ScreenCommand::DismissReport => model.screen_dismiss_test_report(),
        ScreenCommand::DismissFailure => model.screen_dismiss_connection_failure(),
        ScreenCommand::DismissNotice(kind) => model.screen_dismiss_notice(kind),
        ScreenCommand::Close => {
            model.close_picker();
        }
    }
}

// ── Starting surface ────────────────────────────────────────────────────────

/// Shown for the one frame between a confirmed selection and runtime startup.
pub fn starting_ui(model: &AppModel, ui: &mut Ui) {
    let layout = Layout::for_window(ui.available_width(), ui.available_height());
    egui::Frame::NONE
        .inner_margin(egui::Margin::same(layout.gutter as i8))
        .show(ui, |ui| {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(theme::ACCENT));
                ui.label(theme::body("Starting the workspace…"));
                if let Some(error) = model.launch().error() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(sanitize_display(&error.message(), 400))
                            .font(FontId::proportional(theme::BODY_SIZE))
                            .color(theme::ERROR),
                    );
                }
            });
        });
}

// ── Workspace strip and stable widget ids ──────────────────────────────────

/// Stable id for one workspace tab.
pub fn workspace_tab_id(id: WorkspaceId) -> egui::Id {
    egui::Id::unique(("made-workspace-tab", id.get()))
}

/// Stable id for one workspace tab's close affordance.
pub fn workspace_tab_close_id(id: WorkspaceId) -> egui::Id {
    egui::Id::unique(("made-workspace-close", id.get()))
}

/// Stable id for a global top-bar control.
pub fn top_action_id(action: &str) -> egui::Id {
    egui::Id::unique(("made-top-action", action))
}

/// Stable id for a top-bar control whose state belongs to one workspace.
pub fn top_workspace_action_id(id: WorkspaceId, action: &str) -> egui::Id {
    egui::Id::unique(("made-top-workspace-action", action, id.get()))
}

/// Stable id for the workspace explorer splitter.
pub fn explorer_splitter_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-explorer-splitter", pane_id))
}

/// Horizontal inset before the first tab glyph or label.
const WORKSPACE_TAB_INSET: f32 = 10.0;
/// Space kept from a label's right edge to the tab's right edge. This covers
/// the reserved 24px close target plus its optical gap.
const WORKSPACE_TAB_CLOSE_SLOT: f32 = 26.0;
/// 16px icon plus a 6px gap before the label.
const WORKSPACE_TAB_ICON_SIZE: f32 = 16.0;
const WORKSPACE_TAB_ICON_GAP: f32 = 6.0;
const WORKSPACE_TAB_ICON_SLOT: f32 = WORKSPACE_TAB_ICON_SIZE + WORKSPACE_TAB_ICON_GAP;
/// Extra right-edge allowance retained in the tab-width and label budget so the
/// approved geometry stays unchanged as indicators appear.
const WORKSPACE_TAB_RIGHT_EDGE_ALLOWANCE: f32 = 14.0;
/// Fixed text growth kept beyond the old layout after the icon slot and
/// right-edge allowance.
const WORKSPACE_TAB_TEXT_GROWTH: f32 = 12.0;
/// Corner inset of the status dot.
const WORKSPACE_TAB_STATUS_CORNER_INSET: f32 = 10.0;
/// Status dot radius for a 4px diameter.
const WORKSPACE_TAB_STATUS_DOT_RADIUS: f32 = 2.0;
/// Gentle busy pulse: 1.8s period and a 0.35 minimum opacity.
const WORKSPACE_TAB_BUSY_PULSE_PERIOD: f64 = 1.8;
const WORKSPACE_TAB_BUSY_PULSE_MIN: f32 = 0.35;
/// Steps from the dimmest to the brightest. The change in one is no greater
/// than the greatest that a frame every 50 ms would show.
const BUSY_PULSE_STEPS: f64 = 12.0;
/// Crossfade time between the status dot and the close glyph.
const WORKSPACE_TAB_CLOSE_FADE_TIME: f32 = 0.15;

fn fade_color(color: Color32, opacity: f32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(
        r,
        g,
        b,
        (a as f32 * opacity.clamp(0.0, 1.0))
            .round()
            .clamp(0.0, 255.0) as u8,
    )
}

/// Busy-dot opacity as an 8-bit alpha value. One full sine period is
/// [`WORKSPACE_TAB_BUSY_PULSE_PERIOD`], with no movement or size change.
fn workspace_busy_status_alpha(time: f64) -> u8 {
    let phase = (time * std::f64::consts::TAU / WORKSPACE_TAB_BUSY_PULSE_PERIOD).sin();
    let opacity = WORKSPACE_TAB_BUSY_PULSE_MIN
        + (1.0 - WORKSPACE_TAB_BUSY_PULSE_MIN) * (phase as f32 * 0.5 + 0.5);
    (opacity * 255.0).round().clamp(0.0, 255.0) as u8
}

/// The time until the pulse has changed by a step. Each step changes it as much:
/// frames at even times would show almost nothing new where it turns, and one
/// draws the whole window.
fn next_busy_step(time: f64) -> std::time::Duration {
    use std::f64::consts::PI;
    // From where it is dimmest to where it is brightest, or back.
    let half = WORKSPACE_TAB_BUSY_PULSE_PERIOD / 2.0;
    let gone = (time + half / 2.0).rem_euclid(half);
    let changed = (1.0 - (gone / half * PI).cos()) / 2.0;
    // A frame that comes just before its step is taken for it.
    let step = (changed * BUSY_PULSE_STEPS + 0.1).floor() + 1.0;
    // After the last step comes the first one of the way back.
    let (step, turn) = if step > BUSY_PULSE_STEPS {
        (1.0, half)
    } else {
        (step, 0.0)
    };
    let at = turn + (1.0 - 2.0 * step / BUSY_PULSE_STEPS).acos() / PI * half;
    std::time::Duration::from_secs_f64((at - gone).max(0.01))
}

/// A tab's width before the strip runs short. The status dot fits the room every
/// tab keeps for its close target, so it adds none.
fn workspace_tab_width(label: &str, layout: &Layout) -> f32 {
    let chars = label.chars().count() as f32;
    (chars * 6.2
        + 38.0
        + WORKSPACE_TAB_ICON_SLOT
        + WORKSPACE_TAB_RIGHT_EDGE_ALLOWANCE
        + WORKSPACE_TAB_TEXT_GROWTH)
        .clamp(
            workspace_tab_min_width(layout),
            if layout.compact { 230.0 } else { 280.0 },
        )
}

/// The narrowest a tab gets.
fn workspace_tab_min_width(layout: &Layout) -> f32 {
    if layout.compact {
        84.0
    } else {
        96.0
    }
}

/// Text width left after the close slot, right-edge allowance and icon slot.
fn workspace_tab_label_width(width: f32) -> f32 {
    (width
        - WORKSPACE_TAB_INSET
        - WORKSPACE_TAB_CLOSE_SLOT
        - WORKSPACE_TAB_RIGHT_EDGE_ALLOWANCE
        - WORKSPACE_TAB_ICON_SLOT)
        .max(8.0)
}

/// What a status dot says in words.
pub(crate) fn status_word(activity: SessionActivity) -> &'static str {
    match activity {
        SessionActivity::Attention => "Needs attention",
        SessionActivity::Busy => "Running",
        SessionActivity::Idle => "Idle",
    }
}

/// The word for the most urgent of a tab's sessions.
fn sessions_status_word(sessions: &[SessionActivity]) -> Option<&'static str> {
    most_urgent_status(sessions).map(status_word)
}

/// The vendored icon of a mark name, resolved once per name.
fn vendored_mark(name: &'static str) -> crate::explorer_icons::IconId {
    static RESOLVED: Mutex<Vec<(&'static str, crate::explorer_icons::IconId)>> =
        Mutex::new(Vec::new());
    let mut resolved = RESOLVED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, icon)) = resolved.iter().find(|(known, _)| *known == name) {
        return *icon;
    }
    let icon = crate::explorer_icons::icon_by_file_name(name)
        .expect("a vendored mark is part of the explorer icons");
    resolved.push((name, icon));
    icon
}

/// The menu leading image of an integration's declared mark.
pub(crate) fn mark_leading(mark: Mark) -> theme::MenuLeading {
    match mark {
        Mark::Vendored(name) => {
            let icon = vendored_mark(name);
            theme::MenuLeading::Image {
                uri: icon.uri(),
                bytes: icon.bytes(),
            }
        }
        Mark::Image { uri, bytes } => theme::MenuLeading::Image { uri, bytes },
    }
}

/// Accessible tab name, including the status in words when present.
fn workspace_tab_accessible_label(label: &str, status: Option<&str>) -> String {
    let label = sanitize_display(label, 300);
    match status {
        Some(status) => format!("{label} — {status}"),
        None => label,
    }
}

/// The accessible name of a tab: a branded tab names its program, then the
/// session title its label shows; a shell tab names its label.
fn workspace_tab_name(tab: &WorkspaceTabInfo, status: Option<&str>) -> String {
    let label = match &tab.brand {
        Some(brand) => match &brand.shown {
            Some(title) => format!("{} — {title}", brand.entry.descriptor().label),
            None => brand.entry.descriptor().label.to_owned(),
        },
        None => tab.label.clone(),
    };
    let label = match &tab.ssh {
        Some(host) => format!("{label} on SSH host {}", sanitize_display(&host.name, 128)),
        None => label,
    };
    workspace_tab_accessible_label(&label, status)
}

/// Choose bounded visible tab indices while keeping the active tab visible.
///
/// `trailing_width` reserves a mandatory control after the tabs (the header's
/// Open folder `+`). When the tabs still overflow, the overflow trigger's width
/// is reserved before it as well. After the active tab the `preferred` ones are
/// fitted first, in their order, and then the others left to right.
fn bounded_tab_indices(
    widths: &[f32],
    active: Option<usize>,
    preferred: &[usize],
    available: f32,
    gap: f32,
    trailing_width: Option<f32>,
) -> (Vec<usize>, bool) {
    if widths.is_empty() {
        return (Vec::new(), false);
    }
    let total: f32 = widths.iter().sum::<f32>() + gap * (widths.len().saturating_sub(1) as f32);
    let trailing = trailing_width.unwrap_or(0.0);
    let trailing_gap = if trailing_width.is_some() { gap } else { 0.0 };
    if total + trailing_gap + trailing <= available {
        return ((0..widths.len()).collect(), false);
    }
    let overflow_width = OVERFLOW_TRIGGER_WIDTH + gap;
    let budget = (available - trailing_gap - trailing - overflow_width).max(0.0);
    let active = active.filter(|index| *index < widths.len());
    let mut visible = Vec::new();
    let mut used = 0.0;
    // Reserve the active tab's real width before filling the remaining budget.
    // The previous heuristic could swap in a wide active tab after truncation
    // and overlap the fixed workspace controls.
    if let Some(active) = active {
        visible.push(active);
        used = widths[active];
    }
    for index in preferred.iter().copied().chain(0..widths.len()) {
        if visible.contains(&index) {
            continue;
        }
        let Some(width) = widths.get(index) else {
            continue;
        };
        let extra = if visible.is_empty() {
            *width
        } else {
            *width + gap
        };
        // Stop at the first that does not fit: a narrower one after it would
        // take its place out of order.
        if used + extra > budget {
            break;
        }
        visible.push(index);
        used += extra;
    }
    if visible.is_empty() {
        visible.push(active.unwrap_or(0));
    }
    visible.sort_unstable();
    (visible, true)
}

struct WorkspaceTabInfo {
    id: WorkspaceId,
    label: String,
    /// The folder the tab is in, on its host: its program's, else its shell's.
    path: String,
    /// The branch checked out there, or the commit of a detached HEAD.
    branch: Option<String>,
    /// The SSH host of a remote tab: its badge, tooltip line and accessible
    /// name.
    ssh: Option<TabHost>,
    /// The integration that brands the tab: its label, mark and dots.
    brand: Option<TabBrand>,
    sessions: Vec<SessionActivity>,
    /// What the tab's context menu can open in the tab's folder.
    launch_kinds: Vec<crate::open_workspace::LaunchKind>,
    /// Open file or git diff of this workspace, when any: the data its file
    /// tab member presents.
    file_member: Option<crate::workbench::FileTabMember>,
}

/// Center of the SSH host badge: the bottom-right of the leading icon slot.
pub fn ssh_tab_badge_center(icon_rect: egui::Rect) -> egui::Pos2 {
    icon_rect.max - egui::vec2(3.5, 3.5)
}

/// Center of the git badge on a diff's file icon: the bottom-right corner, or
/// the top-right one when the SSH host badge takes that.
pub fn git_tab_badge_center(icon_rect: egui::Rect, ssh: bool) -> egui::Pos2 {
    let badge = ssh_tab_badge_center(icon_rect);
    if ssh {
        // High enough that the SSH badge's disc does not cut its glyph.
        egui::pos2(badge.x, icon_rect.top() + 2.2)
    } else {
        badge
    }
}

/// Center of the session/agent status dot on a collapsed member icon: the
/// top-right corner of the 16×16 leading icon, inside the 20×20 hover fill and
/// clear of the bottom-right SSH host badge.
pub fn member_status_dot_center(icon_rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(icon_rect.right() - 1.5, icon_rect.top() + 1.5)
}

/// The most urgent activity across a tab's sessions:
/// `Attention` > `Busy` > `Idle`.
fn most_urgent_status(sessions: &[SessionActivity]) -> Option<SessionActivity> {
    let mut best = None;
    for activity in sessions {
        match activity {
            SessionActivity::Attention => return Some(SessionActivity::Attention),
            SessionActivity::Busy => best = Some(SessionActivity::Busy),
            SessionActivity::Idle => {
                best.get_or_insert(SessionActivity::Idle);
            }
        }
    }
    best
}

/// The pulsing color of what is busy now, which keeps the window repainting.
pub(crate) fn busy_dot_color(ui: &Ui) -> Color32 {
    let time = ui.input(|input| input.time);
    // Beside a turning globe it shows in the frames of that one.
    let next = theme::shared_frames(ui.ctx()).unwrap_or_else(|| next_busy_step(time));
    ui.ctx().request_repaint_after(next);
    let alpha = workspace_busy_status_alpha(time);
    fade_color(theme::ACCENT, f32::from(alpha) / 255.0)
}

/// Paint a status dot, `fade` opaque: running pulses, the others stand still.
pub(crate) fn paint_status_dot(ui: &Ui, center: egui::Pos2, activity: SessionActivity, fade: f32) {
    let color = match activity {
        SessionActivity::Idle => theme::TEXT_TERTIARY,
        SessionActivity::Attention => theme::WARNING,
        SessionActivity::Busy => busy_dot_color(ui),
    };
    ui.painter().circle_filled(
        center,
        WORKSPACE_TAB_STATUS_DOT_RADIUS,
        fade_color(color, fade),
    );
}

/// Paint a tab's status dot with a cutout ring at the top-right corner of a
/// collapsed member icon, without allocating extra width.
fn paint_member_icon_status_dot(
    ui: &Ui,
    icon_rect: egui::Rect,
    sessions: &[SessionActivity],
    cutout: Color32,
) {
    let Some(activity) = most_urgent_status(sessions) else {
        return;
    };
    let center = member_status_dot_center(icon_rect);
    ui.painter()
        .circle_filled(center, WORKSPACE_TAB_STATUS_DOT_RADIUS + 1.0, cutout);
    paint_status_dot(ui, center, activity, 1.0);
}

/// The SSH host a workspace tab is bound to.
struct TabHost {
    /// Saved display name.
    name: String,
    /// `[user@]host[:port]`.
    address: String,
    /// The host bar state shape while the transport is not connected.
    state: Option<theme::HostStatusGlyph>,
}

/// The integration that brands a workspace tab.
struct TabBrand {
    entry: IntegrationRef,
    /// Sanitized tooltip title, for an integration whose tooltip names its
    /// session.
    title: Option<String>,
    /// The session title the label shows, when it does not fall back to the
    /// catalog label.
    shown: Option<String>,
}

/// The first integration of the tab's list, in rank order, whose presentation
/// brands the tab, with that presentation.
pub(crate) fn tab_brand(workbench: &Workbench) -> Option<(IntegrationRef, Presentation)> {
    let list = workbench.integrations();
    let generic = rank_order(list).into_iter().find_map(|index| {
        workbench
            .presentation_of(index)
            .map(|presentation| (list[index], presentation))
    });
    if workbench.is_remote() && !workbench.is_outside_terminal() {
        // BEGIN remote-path (AIA-02)
        return remote_tab_brand(workbench, list, generic);
        // END remote-path
    }
    generic
}

// BEGIN remote-path (AIA-02)
/// The branding of a remote tab, in the local order. OpenCode and Grok Build
/// present from the tab's own server state; an integration that presents from
/// its tab state (Claude Code) yields to OpenCode and ranks above Grok Build.
fn remote_tab_brand(
    workbench: &Workbench,
    list: IntegrationList,
    generic: Option<(IntegrationRef, Presentation)>,
) -> Option<(IntegrationRef, Presentation)> {
    let opencode =
        list.contains(&crate::integrations::OPENCODE) && workbench.remote_opencode_active();
    let grok_dots = workbench.remote_grok_activities();
    let remote_grok = list.contains(&crate::integrations::GROK)
        && crate::integrations::grok::workspace_grok_branded(
            opencode,
            workbench.terminal_target(),
            workbench.remote_grok_running(),
            grok_dots.len(),
        );
    let generic = generic
        .filter(|_| crate::integrations::claude_code::workspace_claude_branded(opencode, true));
    if opencode {
        let dots = workbench
            .session_map()
            .rows()
            .iter()
            .map(SessionRow::activity)
            .collect();
        Some((
            crate::integrations::OPENCODE,
            Presentation { dots, title: None },
        ))
    } else if generic.is_some() {
        generic
    } else if remote_grok {
        Some((
            crate::integrations::GROK,
            Presentation {
                dots: grok_dots,
                title: None,
            },
        ))
    } else {
        None
    }
}

/// The programs of a remote tab that present from its server state.
fn remote_tab_programs(workbench: &Workbench) -> Vec<(IntegrationRef, Presentation)> {
    let grok = Presentation {
        dots: workbench.remote_grok_activities(),
        title: None,
    };
    let grok = (!grok.dots.is_empty()).then_some((crate::integrations::GROK, grok));
    tab_brand(workbench).into_iter().chain(grok).collect()
}
// END remote-path

/// The tab of one workspace.
/// Longest tab label before sanitizing truncates it; the tab ellipsizes the
/// rest to its width.
const WORKSPACE_TAB_LABEL_MAX_CHARS: usize = 120;

/// The last component of a slash-separated path; `/` names the root.
fn folder_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .map_or_else(|| path.to_owned(), str::to_owned)
}

/// A sanitized, bounded label, or `None` when nothing printable remains.
fn bounded_label(text: &str) -> Option<String> {
    let label = sanitize_display(text.trim(), WORKSPACE_TAB_LABEL_MAX_CHARS);
    let label = label.trim();
    (!label.is_empty()).then(|| label.to_owned())
}

/// The session title a branded tab shows: the active session of the session
/// channel's owner, or the title its presentation names. `None` when the tab
/// falls back to the program's catalog label.
fn branded_session_title(
    workbench: &Workbench,
    entry: IntegrationRef,
    presentation: &Presentation,
) -> Option<String> {
    let title = if workbench.lists_channel_sessions(entry) {
        let map = workbench.session_map();
        map.rows()
            .iter()
            .find(|row| Some(row.session_id.as_str()) == map.active_session_id())
            .map(|row| row.title.clone())
            .filter(|title| title != crate::session_map::UNTITLED)
            .or_else(|| workbench.kept_title())
    } else {
        presentation.title.clone()
    };
    title
        .and_then(|title| bounded_label(&title))
        .filter(|title| title != entry.descriptor().label)
}

/// Every program that runs in a tab with what it presents, not only the one
/// that brands it.
fn tab_programs(workbench: &Workbench) -> Vec<(IntegrationRef, Presentation)> {
    let list = workbench.integrations();
    let mut found: Vec<_> = (0..list.len())
        .filter_map(|index| Some((list[index], workbench.presentation_of(index)?)))
        .collect();
    if workbench.is_remote() && !workbench.is_outside_terminal() {
        for (entry, presentation) in remote_tab_programs(workbench) {
            if !found.iter().any(|(known, _)| *known == entry) {
                found.push((entry, presentation));
            }
        }
    }
    found
}

/// How many sessions other than `id` of `program` are active in a tab. A
/// program that lists stored sessions too counts its open one and those that
/// are not idle; every session another program presents is open there.
pub(crate) fn other_active_sessions(
    workbench: &Workbench,
    program: made_remote::sessions::SessionProgram,
    id: &str,
) -> usize {
    let mut others = 0;
    for (entry, presentation) in tab_programs(workbench) {
        let own = entry.session_program() == Some(program);
        others += if workbench.lists_channel_sessions(entry) {
            let map = workbench.session_map();
            map.rows()
                .iter()
                .filter(|row| {
                    let open = Some(row.session_id.as_str()) == map.active_session_id();
                    (open || row.activity() != SessionActivity::Idle)
                        && !(own && row.session_id == id)
                })
                .count()
        } else {
            // A program that names no session shows the one it was opened for.
            let shows_it = own
                && workbench
                    .open_session(program)
                    .is_none_or(|open| open == id);
            presentation.dots.len().saturating_sub(shows_it.into())
        };
    }
    others
}

/// How the session of `program` that `workbench` has open stands there: its
/// status and its title.
pub(crate) fn tab_session_state(
    workbench: &Workbench,
    program: made_remote::sessions::SessionProgram,
) -> (Option<SessionActivity>, Option<String>) {
    let Some((entry, presentation)) = tab_programs(workbench)
        .into_iter()
        .find(|(entry, _)| entry.session_program() == Some(program))
    else {
        return (None, None);
    };
    let title = branded_session_title(workbench, entry, &presentation);
    let status = if workbench.lists_channel_sessions(entry) {
        let map = workbench.session_map();
        map.rows()
            .iter()
            .find(|row| Some(row.session_id.as_str()) == map.active_session_id())
            .map(|row| row.activity())
    } else {
        workbench
            .reported_dot(entry, presentation.dots.len())
            .and_then(|dot| presentation.dots.get(dot).copied())
    };
    (status, title)
}

/// The label of a workspace tab: a branded tab names its active session,
/// falling back to the program's catalog label; a shell tab names its
/// shell's current directory (the remote cwd for an SSH tab).
pub(crate) fn workspace_tab_label(workbench: &Workbench) -> String {
    let label = match tab_brand(workbench) {
        Some((entry, presentation)) => branded_session_title(workbench, entry, &presentation)
            .unwrap_or_else(|| entry.descriptor().label.to_owned()),
        None => match workbench.remote_cwd_label() {
            Some(cwd) => folder_name(&cwd),
            None => folder_name(&workbench.shell_cwd().display().to_string()),
        },
    };
    bounded_label(&label).unwrap_or_else(|| "Workspace".to_owned())
}

fn workspace_tab_info(id: WorkspaceId, workbench: &Workbench) -> WorkspaceTabInfo {
    let label = workspace_tab_label(workbench);
    let branded = tab_brand(workbench);
    // Session dots follow the brand, so stale rows cannot paint status after a
    // disconnect or fatal protocol failure.
    let (brand, sessions) = match branded {
        Some((entry, presentation)) => {
            let shown = branded_session_title(workbench, entry, &presentation);
            (
                Some(TabBrand {
                    entry,
                    title: shown.clone().or(presentation.title),
                    shown,
                }),
                presentation.dots,
            )
        }
        None => (None, Vec::new()),
    };
    let path = workbench.tab_folder(brand.is_some());
    WorkspaceTabInfo {
        id,
        label,
        branch: workbench.branch_of(&path),
        path,
        ssh: workbench.remote_host().map(|(name, address)| TabHost {
            name,
            address,
            state: workbench.remote_transport_glyph(),
        }),
        brand,
        sessions,
        launch_kinds: Vec::new(),
        file_member: workbench.file_tab_member(),
    }
}

/// What the tooltip of a tab, or of a member icon, says: one fact per line.
struct TabTooltip {
    /// The session, folder or file.
    title: String,
    /// The most urgent status of the tab's sessions.
    status: Option<SessionActivity>,
    /// What stands beside the status: the program, when the title is not its
    /// name, or how a file is shown.
    note: Option<String>,
    path: String,
    branch: Option<String>,
    /// Name and address.
    ssh: Option<(String, String)>,
}

impl TabTooltip {
    fn new(tab: &WorkspaceTabInfo, member: TabMember) -> Self {
        let ssh = tab.ssh.as_ref().map(|host| {
            (
                sanitize_display(&host.name, 128),
                sanitize_display(&host.address, 300),
            )
        });
        if let (TabMember::File(_), Some(file)) = (member, &tab.file_member) {
            return Self {
                title: sanitize_display(&file.label, 80),
                status: None,
                note: Some(if file.dirty {
                    format!("{} · Unsaved changes", file.mode)
                } else {
                    file.mode.to_owned()
                }),
                path: sanitize_display(&file.path, 900),
                branch: None,
                ssh,
            };
        }
        let program = tab
            .brand
            .as_ref()
            .map(|brand| brand.entry.descriptor().label);
        let title = match &tab.brand {
            Some(TabBrand {
                title: Some(title), ..
            }) => title.clone(),
            _ => tab.label.clone(),
        };
        Self {
            note: program
                .filter(|program| *program != title)
                .map(str::to_owned),
            title,
            status: most_urgent_status(&tab.sessions),
            path: sanitize_display(&tab.path, 900),
            branch: tab
                .branch
                .as_deref()
                .map(|branch| sanitize_display(branch, 200)),
            ssh,
        }
    }

    fn text(&self) -> String {
        let status = self.status.as_ref().map(|status| status_word(*status));
        let facts: Vec<&str> = status.into_iter().chain(self.note.as_deref()).collect();
        let mut lines = vec![self.title.clone()];
        lines.extend((!facts.is_empty()).then(|| facts.join(" · ")));
        lines.extend((!self.path.is_empty()).then(|| self.path.clone()));
        lines.extend(self.branch.clone());
        lines.extend(
            self.ssh
                .as_ref()
                .map(|(name, address)| format!("SSH: {name} ({address})")),
        );
        lines.join("\n")
    }
}

/// The tooltip of `member` of `tab`: the title beside the tab's own icon, then
/// its status, folder, branch and SSH host, each with its mark and color.
fn tab_tooltip_ui(ui: &mut Ui, tab: &WorkspaceTabInfo, member: TabMember) {
    let facts = TabTooltip::new(tab, member);
    tooltip::begin(ui);
    let fill = ui.visuals().window_fill();
    tooltip::title(ui, &facts.title, |ui, icon| {
        paint_member_leading(ui, icon, member, tab, theme::TEXT_SECONDARY, fill);
    });
    let status = facts.status.map(|status| (status, status_word(status)));
    tooltip::status(ui, status, facts.note.as_deref());
    if !facts.path.is_empty() {
        tooltip::path(ui, &facts.path);
    }
    if let Some(branch) = &facts.branch {
        tooltip::branch(ui, branch);
    }
    if let Some((name, address)) = &facts.ssh {
        let bold = tooltip::bold_font(ui.ctx(), theme::BUTTON_SIZE);
        let small = FontId::proportional(theme::BUTTON_SIZE);
        let runs = vec![
            tooltip::run("SSH: ", &bold, theme::ACCENT),
            tooltip::run(name, &bold, theme::TEXT_PRIMARY),
            tooltip::run(&format!(" ({address})"), &small, theme::TEXT_TERTIARY),
        ];
        tooltip::line(ui, runs, |ui, icon| {
            theme::paint_icon(ui.painter(), icon, theme::IconGlyph::Servers, theme::ACCENT);
        });
    }
}

/// What a workspace tab shows, for tests of the presentation seam.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSummary {
    /// The workspace.
    pub id: WorkspaceId,
    /// The member this summary presents: the workspace's terminal surface,
    /// or its file/diff surface.
    pub member: TabMember,
    /// Tab label.
    pub label: String,
    /// The mark painted in the tab, or `None` for the terminal glyph.
    pub mark: Option<Mark>,
    /// The status dot.
    pub dot: Option<SessionActivity>,
    /// The lines of the tooltip.
    pub tooltip: String,
    /// Accessible name of the tab.
    pub accessible_name: String,
    /// The SSH host badge: `None` on a local tab, else the host bar state
    /// shape it paints (`None` inside while connected).
    pub ssh_badge: Option<Option<theme::HostStatusGlyph>>,
    /// The group this workspace belongs to, `None` on a plain tab.
    pub group: Option<GroupId>,
    /// Whether this workspace is its group's focused member (the one its tab
    /// presents); always `false` on a plain tab.
    pub focused: bool,
}

/// Every member of the strip in strip order, group members consecutively,
/// as the tabs and icons present them.
#[doc(hidden)]
pub fn workspace_tab_summaries(model: &AppModel) -> Vec<TabSummary> {
    model
        .tab_slots()
        .iter()
        .flat_map(|slot| {
            let group = match slot {
                Slot::Group { id, .. } => Some(*id),
                Slot::Single(_) => None,
            };
            slot.members()
                .iter()
                .map(move |member| (*member, group, group.is_some() && slot.focused() == *member))
        })
        .filter_map(|(member, group, focused)| {
            let id = member.workspace();
            let tab = workspace_tab_info(id, model.workspace(id)?);
            let status = sessions_status_word(&tab.sessions);
            let tooltip = TabTooltip::new(&tab, member).text();
            let (mark, accessible_name, dot, label) = match member {
                TabMember::Workspace(_) => (
                    tab.brand
                        .as_ref()
                        .map(|brand| brand.entry.descriptor().mark),
                    workspace_tab_name(&tab, status),
                    most_urgent_status(&tab.sessions),
                    tab.label.clone(),
                ),
                TabMember::File(_) => {
                    let file = tab.file_member.as_ref()?;
                    (
                        None,
                        file_member_accessible_name(file, tab.ssh.as_ref()),
                        None,
                        file.label.clone(),
                    )
                }
            };
            Some(TabSummary {
                id,
                member,
                group,
                focused,
                mark,
                tooltip,
                accessible_name,
                ssh_badge: tab.ssh.as_ref().map(|host| host.state),
                dot,
                label,
            })
        })
        .collect()
}

/// The pill of one About integration row: the primary integration keeps its
/// status pill; declared rows keep their row pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AboutPill {
    Status(IntegrationStatus),
    Row(DiagnosticsPill),
}

impl AboutPill {
    /// 2 for unsupported, 1 for degraded or failed, 0 otherwise.
    fn severity(self) -> u8 {
        match self {
            Self::Status(IntegrationStatus::Unsupported) => 2,
            Self::Status(IntegrationStatus::Degraded) | Self::Row(DiagnosticsPill::Degraded) => 1,
            _ => 0,
        }
    }
}

/// One integration row of the About card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AboutRow<'a> {
    /// The integration the row belongs to; `None` for the neutral headline.
    pub entry: Option<IntegrationRef>,
    pub pill: AboutPill,
    pub sentence: &'a str,
}

/// The About card's integration rows and headline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AboutIntegrations<'a> {
    /// The tab's overall state: the most severe actionable row (catalog order
    /// breaks ties), else the active program's row, else a neutral inactive
    /// sentence.
    pub headline: AboutRow<'a>,
    /// Every integration of `list` with diagnostics, as ordinary rows in list
    /// order.
    pub rows: Vec<AboutRow<'a>>,
}

/// Sentence of the headline when no program integration is active.
pub const NO_PROGRAM_INTEGRATION: &str = "No program integration is active.";

/// Build the About rows and headline of `snapshot` for a tab over `list`
/// whose active program is `active`.
pub fn about_integrations<'a>(
    snapshot: &'a DiagnosticsSnapshot,
    list: IntegrationList,
    active: Option<IntegrationRef>,
) -> AboutIntegrations<'a> {
    use crate::integrations::DiagnosticsDecl;
    let rows: Vec<AboutRow<'a>> = list
        .iter()
        .filter_map(|entry| match entry.diagnostics() {
            DiagnosticsDecl::Primary => Some(AboutRow {
                entry: Some(*entry),
                pill: AboutPill::Status(snapshot.status),
                sentence: snapshot.reason.as_str(),
            }),
            DiagnosticsDecl::Row(decl) => snapshot.row(decl.status_key).map(|row| AboutRow {
                entry: Some(*entry),
                pill: AboutPill::Row(row.pill),
                sentence: row.sentence.as_str(),
            }),
            DiagnosticsDecl::None => None,
        })
        .collect();
    // A program that is merely absent is actionable only as the active one.
    let severity = |row: &AboutRow<'_>| match row.entry {
        Some(entry)
            if row.entry != active
                && matches!(row.pill, AboutPill::Status(_))
                && entry.reason_is_absence(snapshot.reason_code) =>
        {
            0
        }
        _ => row.pill.severity(),
    };
    let worst = rows.iter().map(severity).max().unwrap_or(0);
    let headline = rows
        .iter()
        .find(|row| worst > 0 && severity(row) == worst)
        .or_else(|| {
            rows.iter()
                .find(|row| active.is_some() && row.entry == active)
        })
        .copied()
        .unwrap_or(AboutRow {
            entry: None,
            pill: AboutPill::Row(DiagnosticsPill::Inactive),
            sentence: NO_PROGRAM_INTEGRATION,
        });
    AboutIntegrations { headline, rows }
}

/// A section that carries only the session-channel owner's bridge data.
fn owner_section(owner: Option<&str>, section: &str) -> String {
    match owner {
        Some(owner) => format!("{} {section}", owner.to_uppercase()),
        None => section.to_owned(),
    }
}

/// The About rows and headline of `workbench`, whose active program is the
/// integration branding the tab.
fn workbench_about<'a>(
    workbench: &Workbench,
    snapshot: &'a DiagnosticsSnapshot,
) -> AboutIntegrations<'a> {
    about_integrations(
        snapshot,
        workbench.integrations(),
        tab_brand(workbench).map(|(entry, _)| entry),
    )
}

/// The About card headline sentence of `workbench`.
pub fn about_headline(workbench: &Workbench) -> String {
    let snapshot = workbench.diagnostics_snapshot();
    workbench_about(workbench, &snapshot)
        .headline
        .sentence
        .to_owned()
}

/// The integration rows under the headline; the headline row is shown once.
fn about_rows_ui(ui: &mut Ui, about: &AboutIntegrations<'_>, layout: &Layout) {
    for row in about.rows.iter().filter(|row| **row != about.headline) {
        ui.horizontal(|ui| {
            about_pill_ui(ui, row, layout);
            cut_label(ui, theme::micro(row.sentence), row.sentence);
        });
    }
}

/// A line of text cut at the room left in its row, so that it never widens the
/// window, with the full text on hover.
fn cut_label(ui: &mut Ui, text: egui::RichText, full: &str) {
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(full);
}

fn about_pill_ui(ui: &mut Ui, row: &AboutRow<'_>, layout: &Layout) -> egui::Response {
    match row.pill {
        AboutPill::Status(status) => status_pill_ui(ui, status, row.sentence, layout),
        AboutPill::Row(pill) => integration_status_pill_ui(ui, pill, row.sentence, layout),
    }
}

fn authority_key(id: made_remote::protocol::AuthorityId) -> String {
    id.0.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Stable id for one SSH prompt field.
pub fn ssh_field_id(field: &str) -> egui::Id {
    egui::Id::unique(("made-ssh-field", field))
}

fn ssh_field_hold_id() -> egui::Id {
    egui::Id::unique("made-ssh-field-hold")
}

fn ssh_field_painted_pass_id(field: egui::Id) -> egui::Id {
    egui::Id::unique(("made-ssh-field-painted-pass", field))
}

fn mark_ssh_field_painted(ctx: &egui::Context, field: egui::Id) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| data.insert_temp(ssh_field_painted_pass_id(field), pass));
}

fn terminal_hit_rect_id() -> egui::Id {
    egui::Id::unique("made-terminal-hit-rect")
}

fn held_ssh_field(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.data(|data| data.get_temp::<egui::Id>(ssh_field_hold_id()))
}

fn ssh_field_held(ctx: &egui::Context) -> bool {
    held_ssh_field(ctx).is_some()
}

fn hold_ssh_field(ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|data| data.insert_temp(ssh_field_hold_id(), id));
}

/// Drop the field hold.
fn release_ssh_field_hold(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.remove::<egui::Id>(ssh_field_hold_id());
    });
}

/// The terminal paints after a prompt card and treats a click in its rect as
/// its own. Restore the held prompt field after that.
struct SshFieldFocusRestore;

impl egui::plugin::Plugin for SshFieldFocusRestore {
    fn debug_name(&self) -> &'static str {
        "ssh-field-focus"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        restore_ssh_field_focus(ui);
    }
}

fn restore_ssh_field_focus(ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let Some(field) = ctx.data(|data| data.get_temp::<egui::Id>(ssh_field_hold_id())) else {
        return;
    };
    // Prompts and fields disappear without a per-call-site cleanup (answered,
    // cancelled, transport failure, tab close). `read_response` also exposes
    // the previous pass, so require this field's paint marker from this exact
    // pass before reclaiming focus.
    let painted = ctx.data(|data| data.get_temp::<u64>(ssh_field_painted_pass_id(field)));
    if painted != Some(ctx.cumulative_pass_nr()) {
        release_ssh_field_hold(&ctx);
        return;
    }
    ui.memory_mut(|memory| memory.request_focus(field));
}

fn ssh_text_edit(ui: &mut Ui, field: &str, text: &mut String, password: bool) -> egui::Response {
    let id = ssh_field_id(field);
    let mut edit = egui::TextEdit::singleline(text)
        .id(id)
        .desired_width(f32::INFINITY);
    if password {
        edit = edit.password(true);
    }
    let response = ui.add(edit);
    mark_ssh_field_painted(ui.ctx(), id);
    if response.clicked() {
        response.request_focus();
    }
    if response.clicked() || response.has_focus() {
        hold_ssh_field(ui.ctx(), id);
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: false,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: false,
                },
            );
        });
    }
    response
}

/// Keep a held SSH prompt field focused across the terminal's own focus
/// requests. Installed every frame; it does nothing without a held field.
pub fn install_ssh_field_focus(ctx: &egui::Context) {
    ctx.add_plugin(SshFieldFocusRestore);
}

/// Global workspace tabs.
pub fn workspace_strip(model: &mut AppModel, ui: &mut Ui, chrome: &ChromeLayout) -> StripReport {
    let layout = Layout::for_window(ui.available_width(), ui.ctx().content_rect().height());
    model.sync_file_tab_members();
    let active = model.active_workspace_id();
    let active_member = model.active_member();
    let update_ready = model.update_ready();
    let slots: Vec<Slot> = model.tab_slots().to_vec();
    let mut seen: Vec<WorkspaceId> = Vec::new();
    let tabs: Vec<WorkspaceTabInfo> = slots
        .iter()
        .flat_map(Slot::members)
        .map(|member| member.workspace())
        .filter(|id| {
            if seen.contains(id) {
                false
            } else {
                seen.push(*id);
                true
            }
        })
        .filter_map(|id| {
            let mut tab = workspace_tab_info(id, model.workspace(id)?);
            tab.launch_kinds = model.tab_launch_kinds(id);
            Some(tab)
        })
        .collect();
    let views: Vec<SlotView> = slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let focused = slot.focused();
            let tab = tabs.iter().find(|tab| tab.id == focused.workspace())?;
            let others = slot
                .members()
                .iter()
                .filter(|member| **member != focused)
                .filter_map(|member| {
                    tabs.iter()
                        .find(|tab| tab.id == member.workspace())
                        .map(|tab| (*member, tab))
                })
                .collect();
            Some(SlotView {
                index,
                slot,
                tab,
                others,
                member_of: None,
            })
        })
        .collect();
    let has_workbench = model.workbench().is_some();
    let explorer_visible = model.workbench().is_some_and(Workbench::explorer_visible);
    if let (Some(active), Some(workbench)) = (active, model.workbench()) {
        let target = top_workspace_action_id(active, "explorer");
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(("made-terminal-exit-target", workbench.pane_id())),
                target,
            );
        });
    }
    track_group_focus(ui.ctx());
    track_focus_swaps(ui.ctx(), &slots);
    // Escape cancels a live tab drag here, before the terminal or any card
    // can read it.
    let live_drag = live_tab_drag(&slots, ui.ctx());

    let mut frame = StripFrame::default();
    let mut geometry = None;
    // What the strip covers, for the window-drag handles of the band.
    let mut extents: Vec<egui::Rect> = Vec::new();
    let mut create = false;
    let mut toggle_explorer = false;
    let mut about = false;
    let mut shown_slots: Vec<usize> = Vec::new();
    let mut picked: Option<usize> = None;

    let panel_height = layout.content_top();
    egui::Panel::top("made-workspaces")
        .exact_size(panel_height)
        .frame(egui::Frame::NONE)
        .show_separator_line(false)
        .show(ui, |ui| {
            let header = egui::Rect::from_min_size(
                egui::pos2(layout.gutter, layout.header_top()),
                egui::vec2(
                    (ui.available_width() - 2.0 * layout.gutter).max(1.0),
                    layout.top_height,
                ),
            );
            // No extra horizontal inset: the control row spans the card edges.
            // On macOS the tabs start past the traffic lights; on Windows and
            // Linux the icon group ends before the caption buttons.
            let content = egui::Rect::from_min_max(
                egui::pos2(chrome.strip_left().max(header.left()), header.top()),
                egui::pos2(
                    chrome.icon_group_right().min(header.right()),
                    header.bottom(),
                ),
            );
            let control_gap = if layout.compact { 4.0 } else { 6.0 };
            let wordmark_gap = theme::wordmark_gap(layout.compact);
            let band = ui.max_rect();

            let mut right_specs: Vec<(&'static str, theme::IconGlyph, String, bool)> = Vec::new();
            if has_workbench {
                right_specs.push((
                    "explorer",
                    theme::IconGlyph::PanelRight,
                    if explorer_visible {
                        "Hide explorer"
                    } else {
                        "Show explorer"
                    }
                    .to_owned(),
                    explorer_visible,
                ));
            }
            let icon_extent = theme::icon_action_extent(layout.tab_height);
            let right_width = if right_specs.is_empty() {
                0.0
            } else {
                icon_extent * right_specs.len() as f32
                    + control_gap * (right_specs.len().saturating_sub(1) as f32)
            };
            let right_rect = egui::Rect::from_min_size(
                egui::pos2(
                    (content.right() - right_width).max(content.left()),
                    content.top(),
                ),
                egui::vec2(right_width.min(content.width()), content.height()),
            );
            let mut right = ui.new_child(
                UiBuilder::new()
                    .max_rect(right_rect)
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            right.spacing_mut().item_spacing.x = control_gap;
            for (name, glyph, label, selected) in &right_specs {
                let id = match *name {
                    "explorer" => active
                        .map(|active| top_workspace_action_id(active, name))
                        .unwrap_or_else(|| top_action_id(name)),
                    _ => top_action_id(name),
                };
                let action = theme::icon_action(
                    &mut right,
                    id,
                    *glyph,
                    label,
                    *selected,
                    layout.tab_height,
                    theme::BG_CLEAR,
                );
                extents.push(action.response.rect);
                if *name == "explorer" && action.activated {
                    toggle_explorer = true;
                }
            }

            // Tabs start at the header's left edge. The cached wordmark sits to
            // their right, immediately before the icon group, with a deliberate
            // breathing gap on both sides. It is not a tab and paints no fill.
            let wordmark_width = theme::wordmark_width(ui);
            let wordmark_rect = egui::Rect::from_min_size(
                egui::pos2(
                    (right_rect.left() - wordmark_gap - wordmark_width).max(content.left()),
                    content.top(),
                ),
                egui::vec2(wordmark_width.min(content.width()), content.height()),
            );
            let mut wordmark = ui.new_child(
                UiBuilder::new()
                    .max_rect(wordmark_rect)
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            let trigger = theme::wordmark_about_action(
                &mut wordmark,
                layout.tab_height,
                theme::BG_CLEAR,
                update_ready && active.is_some(),
            );
            extents.push(trigger.response.rect);
            if trigger.activated && active.is_some() {
                about = true;
            }

            let tabs_rect = egui::Rect::from_min_max(
                content.min,
                egui::pos2(
                    (wordmark_rect.left() - wordmark_gap).max(content.left()),
                    content.bottom(),
                ),
            );
            // The selected tab: its workspace may have a file tab elsewhere.
            let active_index = active_member
                .and_then(|member| views.iter().position(|view| view.slot.contains(member)));
            // The tabs shown last frame stay shown while they fit, so selecting
            // one of them never exchanges the others with the overflow list.
            let mut preferred: Vec<usize> = Vec::new();
            for member in shown_members(ui.ctx()) {
                let index = views.iter().position(|view| view.slot.contains(member));
                preferred.extend(index.filter(|index| !preferred.contains(index)));
            }
            let plus_extent = theme::icon_action_extent(layout.tab_height);
            let tabs_available = tabs_rect.width().max(0.0);
            // A group tab shrinks until it fits beside the `+`, and beside the
            // overflow trigger once the tabs overflow; other tabs overflow
            // before icons are lost.
            let plan_slots = |limit: f32| -> Vec<SlotPlan> {
                views
                    .iter()
                    .map(|view| SlotPlan::new(view, &layout, limit))
                    .collect()
            };
            let slot_widths =
                |plans: &[SlotPlan]| -> Vec<f32> { plans.iter().map(SlotPlan::width).collect() };
            let icons_hidden = |plans: &[SlotPlan], visible: &[usize]| {
                visible
                    .iter()
                    .any(|index| plans[*index].shown < views[*index].others.len())
            };
            let trigger_room = OVERFLOW_TRIGGER_WIDTH + control_gap;
            let limit = tabs_available - control_gap - plus_extent;
            let mut plans = plan_slots(limit);
            let (mut visible, mut overflow) = bounded_tab_indices(
                &slot_widths(&plans),
                active_index,
                &preferred,
                tabs_available,
                control_gap,
                Some(plus_extent),
            );
            if overflow || icons_hidden(&plans, &visible) {
                plans = plan_slots(limit - trigger_room);
                (visible, overflow) = bounded_tab_indices(
                    &slot_widths(&plans),
                    active_index,
                    &preferred,
                    tabs_available,
                    control_gap,
                    Some(plus_extent),
                );
                if !overflow && icons_hidden(&plans, &visible) {
                    // Hidden icons make the overflow trigger appear: reserve
                    // its room beside the tabs.
                    (visible, _) = bounded_tab_indices(
                        &slot_widths(&plans),
                        active_index,
                        &preferred,
                        tabs_available - trigger_room,
                        control_gap,
                        Some(plus_extent),
                    );
                    overflow = true;
                }
            }
            // The strip's rectangle for drops: the tab area over the whole
            // header band, the `+` and the overflow trigger included.
            let strip = egui::Rect::from_x_y_ranges(tabs_rect.x_range(), band.y_range());
            let pointer = live_drag.and_then(|_| ui.input(|input| input.pointer.latest_pos()));
            // The open overflow list takes the pointer over the strip.
            let list_rect = ui
                .ctx()
                .read_response(overflow_list_id())
                .map(|response| response.rect);
            let over_list = pointer
                .zip(list_rect)
                .is_some_and(|(pointer, rect)| rect.contains(pointer));
            let strip_view = StripView {
                layout: &layout,
                active_member,
                drag: DragView {
                    area: strip,
                    rows: false,
                    pointer: pointer.filter(|_| !over_list),
                    dimmed: live_drag.map(|drag| drag.source),
                    origin: live_drag.and_then(|drag| drag_origin(&slots, drag.source)),
                },
            };
            let focus_cycle: Vec<egui::Id> = visible
                .iter()
                .map(|index| tab_slot_id(views[*index].slot))
                .collect();
            let mut tab_strip = ui.new_child(
                UiBuilder::new()
                    .max_rect(tabs_rect)
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            tab_strip.spacing_mut().item_spacing.x = control_gap;
            let mut slot_rects = Vec::new();
            for (position, index) in visible.iter().enumerate() {
                let view = &views[*index];
                let rect = workspace_tab_ui(
                    &mut tab_strip,
                    view,
                    &plans[*index],
                    &strip_view,
                    (&focus_cycle, position),
                    &mut frame,
                );
                slot_rects.push((view.index, rect));
                extents.push(rect);
            }
            let mut list = None;
            if overflow {
                let was_open = ui
                    .ctx()
                    .data(|data| data.get_temp::<bool>(overflow_open_id()))
                    .unwrap_or(false);
                let overflow_action = theme::icon_action(
                    &mut tab_strip,
                    top_action_id("workspace-overflow"),
                    theme::IconGlyph::ChevronDown,
                    "More tabs",
                    was_open,
                    layout.tab_height,
                    theme::BG_CLEAR,
                );
                let overflow_response = overflow_action.response;
                extents.push(overflow_response.rect);
                let mut open = was_open != overflow_action.activated;
                let hidden = HiddenTabs {
                    views: &views,
                    plans: &plans,
                    visible: &visible,
                };
                let list_view = StripView {
                    layout: &layout,
                    active_member,
                    drag: DragView {
                        area: list_rect.unwrap_or(egui::Rect::NOTHING),
                        rows: true,
                        pointer,
                        dimmed: strip_view.drag.dimmed,
                        origin: strip_view.drag.origin,
                    },
                };
                (list, picked) = overflow_list(
                    &overflow_response,
                    &mut open,
                    &hidden,
                    &list_view,
                    control_gap,
                    &mut frame,
                );
                ui.ctx()
                    .data_mut(|data| data.insert_temp(overflow_open_id(), open));
            } else {
                ui.ctx()
                    .data_mut(|data| data.remove::<bool>(overflow_open_id()));
            }
            let open_folder = theme::icon_action(
                &mut tab_strip,
                top_action_id("open-folder"),
                theme::IconGlyph::Plus,
                "Open workspace",
                false,
                layout.tab_height,
                theme::BG_CLEAR,
            );
            extents.push(open_folder.response.rect);
            if open_folder.activated {
                create = true;
            }
            shown_slots = visible.iter().map(|index| views[*index].index).collect();
            let strip_geometry = StripGeometry {
                strip,
                header,
                gap: control_gap,
                slots: slot_rects,
                list,
            };
            if let (Some(drag), Some(pointer)) = (live_drag, pointer) {
                // Over another tab's center, releasing groups: the ghost moves
                // below that tab and a preview of the result shows on it.
                let aim = strip_view
                    .drag
                    .origin
                    .map(|origin| drag_aim(Some(pointer), &strip_geometry, origin))
                    .filter(|aim| matches!(aim.outcome, DropOutcome::Group { .. }));
                let face = match drag.source {
                    DragSource::Slot(key) => views
                        .iter()
                        .position(|view| view.slot.key() == key)
                        .map(|index| {
                            let view = &views[index];
                            let plan = &plans[index];
                            GhostFace {
                                member: view.focused(),
                                tab: view.tab,
                                icons: view.others[..other_icons_shown(view, plan)]
                                    .iter()
                                    .map(|(member, tab)| ghost_icon(*member, tab))
                                    .collect(),
                                plain: plan.plain,
                                slot: plan.slot,
                            }
                        }),
                    DragSource::Member(member) => tabs
                        .iter()
                        .find(|tab| tab.id == member.workspace())
                        .map(|tab| GhostFace {
                            member,
                            tab,
                            icons: Vec::new(),
                            plain: member_plain_width(member, tab, &layout),
                            slot: GROUP_ICON_EXTENT,
                        }),
                };
                if let Some(face) = face {
                    paint_drag_ghost(ui.ctx(), &layout, &face, &drag, pointer, aim.is_some());
                }
                let target_slot = aim.and_then(|aim| {
                    let (index, rect) = aim.over?;
                    Some((slots.get(index)?.key(), rect))
                });
                let progress = group_preview_progress(ui.ctx(), target_slot.map(|(key, _)| key));
                if let Some((_, rect)) = target_slot {
                    let moving: Vec<GhostIcon> = match drag.source {
                        DragSource::Slot(key) => slots
                            .iter()
                            .find(|slot| slot.key() == key)
                            .into_iter()
                            .flat_map(|slot| slot.members())
                            .filter_map(|member| {
                                tabs.iter()
                                    .find(|tab| tab.id == member.workspace())
                                    .map(|tab| ghost_icon(*member, tab))
                            })
                            .collect(),
                        DragSource::Member(member) => tabs
                            .iter()
                            .find(|tab| tab.id == member.workspace())
                            .map(|tab| ghost_icon(member, tab))
                            .into_iter()
                            .collect(),
                    };
                    paint_group_preview(ui.ctx(), rect, &moving, progress);
                }
            }
            geometry = Some(strip_geometry);
        });

    if create {
        model.begin_new_workspace();
    }
    // The members of the tabs the strip shows, which keep their place there.
    let mut shown: Vec<TabMember> = shown_slots
        .iter()
        .flat_map(|index| slots[*index].members().iter().copied())
        .collect();
    if let Some(geometry) = &geometry {
        if let Some((source, in_list)) = drive_tab_drag(model, ui.ctx(), geometry, &frame) {
            let moved: Vec<TabMember> = match source {
                DragSource::Member(member) => vec![member],
                DragSource::Slot(key) => slots
                    .iter()
                    .find(|slot| slot.key() == key)
                    .map(|slot| slot.members().to_vec())
                    .unwrap_or_default(),
            };
            shown.retain(|member| !moved.contains(member));
            // A tab dropped on the strip is shown there, whatever it displaces.
            if !in_list {
                shown.splice(0..0, moved);
            }
        }
    }
    // A tab selected in the overflow list and the last visible tab change
    // places.
    if let (Some(picked), Some(last)) = (picked, shown_slots.last().copied()) {
        if model.swap_tabs(last, picked) {
            shown.retain(|member| !slots[last].contains(*member));
        }
    }
    ui.ctx()
        .data_mut(|data| data.insert_temp(shown_members_id(), shown));
    if let Some(member) = frame.remove_from_group {
        model.remove_from_group(member);
    }
    if let Some(group) = frame.ungroup {
        if let Some(index) = model
            .tab_slots()
            .iter()
            .position(|slot| slot.key() == SlotKey::Group(group))
        {
            model.ungroup_tab(index);
        }
    }
    if let Some(id) = frame.activate {
        model.switch_workspace(id);
    }
    if let Some((member, from_keyboard)) = frame.activate_member {
        model.switch_tab_member(member);
        if !from_keyboard {
            if let Some(workbench) = model.workspace_mut(member.workspace()) {
                match member {
                    TabMember::Workspace(_) => workbench.request_terminal_focus(ui.ctx()),
                    TabMember::File(_) => workbench.show_file_surface(true),
                }
            }
        }
    }
    if let Some(id) = frame.close_file {
        let mut focus_terminal = false;
        let mut bring_forward = false;
        if let Some(workbench) = model.workspace_mut(id) {
            workbench.request_close_file_view();
            if workbench.file_tab_member().is_some() {
                bring_forward = true;
            } else if workbench.left_surface() == LeftSurface::Terminal {
                focus_terminal = true;
            }
        }
        if bring_forward {
            model.switch_workspace(id);
        } else if focus_terminal {
            if let Some(workbench) = model.workspace_mut(id) {
                workbench.request_terminal_focus(ui.ctx());
            }
        }
    }
    if let Some((member, kind)) = frame.launch {
        let id = member.workspace();
        if let Err(error) = model.launch_from_member(member, kind) {
            if let Some(workbench) = model.workspace_mut(id) {
                workbench
                    .diag
                    .log_mut()
                    .record(crate::diagnostics::LogLevel::Warn, error);
            }
        }
    }
    if let Some(id) = frame.close {
        model.close_workspace(id);
    }
    let closing = model.close_question().and_then(|id| {
        let index = model.tab_strip_slot(id)?;
        let close = tab_slot_close_id(&model.tab_slots()[index]);
        ui.ctx().read_response(close).map(|response| response.rect)
    });
    crate::close_question_ui::show(model, ui.ctx(), closing);
    if let Some(notice) = model.remote_close_notice() {
        // A floating notice in the window's bottom-left corner, never a label
        // in the strip's layout flow.
        egui::Area::new(egui::Id::unique("made-remote-close-notice"))
            .anchor(
                Align2::LEFT_BOTTOM,
                egui::vec2(layout.gutter, layout.toast_bottom_offset()),
            )
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ui.ctx(), |ui| {
                ui.set_max_width(if layout.compact { 300.0 } else { 360.0 });
                egui::Frame::new()
                    .fill(theme::BG_ELEVATED)
                    .stroke(Stroke::new(1.0, theme::BORDER_CONTROL))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .shadow(theme::SHADOW_TOAST)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(sanitize_display(notice, 180))
                                .font(FontId::proportional(11.0))
                                .color(theme::TEXT_SECONDARY),
                        );
                    });
            });
    }
    if toggle_explorer {
        if let Some(workbench) = model.workbench_mut() {
            workbench.set_explorer_visible(!explorer_visible);
        }
    }
    StripReport { about, extents }
}

/// What the strip reports to its caller: whether the wordmark was activated,
/// and the rectangles the strip covers, which the band's window-drag handles
/// leave alone.
pub struct StripReport {
    pub about: bool,
    pub extents: Vec<egui::Rect>,
}

fn shown_members_id() -> egui::Id {
    egui::Id::unique("made-strip-shown")
}

/// The members of the tabs the strip showed last frame, first to keep first.
fn shown_members(ctx: &egui::Context) -> Vec<TabMember> {
    ctx.data(|data| data.get_temp(shown_members_id()))
        .unwrap_or_default()
}

fn overflow_list_id() -> egui::Id {
    egui::Id::unique("made-overflow-list")
}

fn overflow_open_id() -> egui::Id {
    egui::Id::unique("made-overflow-open")
}

/// Whether the overflow list is on screen. It keeps its own open state, not
/// egui's single popup slot, so a row's context menu can open over it.
pub(crate) fn overflow_list_shown(ctx: &egui::Context) -> bool {
    ctx.read_response(overflow_list_id()).is_some()
}

/// Widest row of the overflow list.
const OVERFLOW_LIST_MAX_WIDTH: f32 = 420.0;

/// What the strip laid out, to tell what is left for the overflow list.
struct HiddenTabs<'a> {
    views: &'a [SlotView<'a>],
    plans: &'a [SlotPlan],
    /// Indices of the views the strip shows.
    visible: &'a [usize],
}

/// The overflow list: every tab the strip does not show, in strip order,
/// painted and acting as the same tab, one per row at one width. A group too
/// wide for all its icons lists the members without one as rows of their own.
/// Returns the rows for drops and the slot whose row was activated, which the
/// strip must bring in.
fn overflow_list(
    trigger: &egui::Response,
    open: &mut bool,
    hidden: &HiddenTabs,
    list: &StripView,
    gap: f32,
    frame: &mut StripFrame,
) -> (Option<ListGeometry>, Option<usize>) {
    let layout = list.layout;
    let screen = trigger.ctx.content_rect();
    let popup_frame = egui::Frame::popup(&trigger.ctx.global_style()).fill(theme::BG_CLEAR_SOLID);
    let limit = (screen.width() - 2.0 * layout.gutter - popup_frame.total_margin().sum().x)
        .min(OVERFLOW_LIST_MAX_WIDTH);
    // One row per hidden slot, and the members no icon shows after it.
    let mut rows: Vec<(usize, Option<Slot>)> = Vec::new();
    for (index, view) in hidden.views.iter().enumerate() {
        let shown = if hidden.visible.contains(&index) {
            hidden.plans[index].shown
        } else {
            rows.push((index, None));
            SlotPlan::new(view, layout, limit).shown
        };
        rows.extend(
            view.others
                .iter()
                .skip(shown)
                .map(|(member, _)| (index, Some(Slot::Single(*member)))),
        );
    }
    let mut rows: Vec<(bool, SlotView, SlotPlan)> = rows
        .iter()
        .filter_map(|(index, member)| {
            let view = &hidden.views[*index];
            let row = match member {
                None => SlotView {
                    others: view.others.clone(),
                    ..*view
                },
                Some(slot) => SlotView {
                    index: view.index,
                    slot,
                    tab: view
                        .others
                        .iter()
                        .find(|(member, _)| *member == slot.focused())?
                        .1,
                    others: Vec::new(),
                    member_of: match view.slot {
                        Slot::Group { id, .. } => Some(*id),
                        Slot::Single(_) => None,
                    },
                },
            };
            let plan = SlotPlan::new(&row, layout, limit);
            Some((!hidden.visible.contains(index), row, plan))
        })
        .collect();
    let width = rows
        .iter()
        .map(|(_, _, plan)| plan.width())
        .fold(0.0, f32::max);
    for (_, _, plan) in &mut rows {
        plan.plain += width - plan.width();
    }
    let focus_cycle: Vec<egui::Id> = rows
        .iter()
        .map(|(_, view, _)| tab_slot_id(view.slot))
        .collect();
    let max_height = screen.bottom()
        - trigger.rect.bottom()
        - layout.gutter
        - popup_frame.total_margin().sum().y;
    let mut picked = None;
    let mut rects = Vec::new();
    let shown = egui::Popup::menu(trigger)
        .id(overflow_list_id())
        .open_bool(open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .layout(egui::Layout::top_down(Align::Min))
        .frame(popup_frame)
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = gap;
                    for (position, (hidden_slot, view, plan)) in rows.iter().enumerate() {
                        let before = frame.activates();
                        let rect =
                            workspace_tab_ui(ui, view, plan, list, (&focus_cycle, position), frame);
                        rects.push(ListRow {
                            index: view.index,
                            rect,
                            member: view.member_of.is_some(),
                        });
                        if frame.activates() && !before {
                            picked = hidden_slot.then_some(view.index);
                            ui.close();
                        }
                    }
                });
        });
    let geometry = shown.map(|shown| ListGeometry {
        rect: shown.response.rect,
        gap,
        rows: rects,
    });
    (geometry, picked)
}

// ── Tab drag, groups and their widgets ─────────────────────────────────────

/// Height of a group member icon target, and its width at rest.
const GROUP_ICON_EXTENT: f32 = 24.0;
/// Narrowest a member icon target gets under space pressure; the icon stays
/// 16px.
const GROUP_ICON_SLOT_MIN: f32 = 18.0;
/// Side of the square fill behind a hovered member icon: the 16px icon with 2px
/// around it, less when the target narrows (never under the icon plus 1px).
const MEMBER_ICON_FILL: f32 = 20.0;
/// Share of `BORDER_CONTROL` mixed into the tab fill behind a hovered member
/// icon.
const MEMBER_ICON_HOVER_SHARE: f32 = 0.4;
/// Height of the hairline between the open tab of a group and its icons.
const GROUP_SEPARATOR_HEIGHT: f32 = 12.0;
/// Share of `BORDER_CONTROL` in that hairline, over the tab's fill.
const GROUP_SEPARATOR_SHARE: f32 = 0.6;
/// How long the dragged tab's ghost takes to lift, and how far it lifts.
const GHOST_LIFT_TIME: f32 = 0.12;
const GHOST_LIFT: f32 = 3.0;
/// How long the group-drop preview takes to fade in, and its icons' opacity.
const GROUP_PREVIEW_TIME: f32 = 0.12;
const GROUP_PREVIEW_OPACITY: f32 = 0.7;
/// Gap between the target tab and the ghost held below it.
const GHOST_BELOW_GAP: f32 = 6.0;
/// How long a focus swap in a group tab animates.
const SWAP_TIME: f64 = 0.18;
/// Width of the overflow trigger that `bounded_tab_indices` reserves.
const OVERFLOW_TRIGGER_WIDTH: f32 = 28.0;
/// Share of a tab's width at each edge that reorders instead of grouping.
const DROP_EDGE_SHARE: f32 = 0.25;

/// Stable id of a group tab's body. The id derives from the group, so keyboard
/// focus, hover and the close reveal survive a focus swap.
pub fn group_tab_id(id: GroupId) -> egui::Id {
    egui::Id::unique(("made-group-tab", id.get()))
}

/// Stable id of a group tab's close affordance.
pub fn group_tab_close_id(id: GroupId) -> egui::Id {
    egui::Id::unique(("made-group-close", id.get()))
}

/// Stable id of a group member's icon.
pub fn group_member_icon_id(id: WorkspaceId) -> egui::Id {
    egui::Id::unique(("made-group-member", id.get()))
}

/// Stable id of a workspace's file/diff member icon inside its tab slot.
pub fn tab_file_member_icon_id(id: WorkspaceId) -> egui::Id {
    egui::Id::unique(("made-tab-file-member", id.get()))
}

/// Stable id of one member's icon: a workspace member keeps its group member
/// id, a file member keeps its file member id.
pub fn tab_member_icon_id(member: TabMember) -> egui::Id {
    match member {
        TabMember::Workspace(id) => group_member_icon_id(id),
        TabMember::File(id) => tab_file_member_icon_id(id),
    }
}

/// Stable id of a plain file tab: an extracted file member keeps a tab id
/// distinct from its workspace's plain tab id.
pub fn file_tab_id(id: WorkspaceId) -> egui::Id {
    egui::Id::unique(("made-file-tab", id.get()))
}

/// Stable id of a plain file tab's close affordance.
pub fn file_tab_close_id(id: WorkspaceId) -> egui::Id {
    egui::Id::unique(("made-file-tab-close", id.get()))
}

/// Stable id of the context menu item that removes a member from its group.
pub fn tab_menu_remove_id() -> egui::Id {
    egui::Id::unique("made-tab-menu-remove")
}

/// Stable id of the context menu item that ungroups a group.
pub fn tab_menu_ungroup_id() -> egui::Id {
    egui::Id::unique("made-tab-menu-ungroup")
}

/// Stable id of the tab context menu item that opens `kind` in the tab's
/// folder.
pub fn tab_menu_launch_id(kind: crate::open_workspace::LaunchKind) -> egui::Id {
    egui::Id::unique(("made-tab-menu-launch", launch_key(kind)))
}

/// The widget id of a slot's tab: a plain workspace tab keeps its workspace
/// id, a plain file tab keeps its own.
pub fn tab_slot_id(slot: &Slot) -> egui::Id {
    match slot {
        Slot::Single(TabMember::Workspace(id)) => workspace_tab_id(*id),
        Slot::Single(TabMember::File(id)) => file_tab_id(*id),
        Slot::Group { id, .. } => group_tab_id(*id),
    }
}

/// The widget id of a slot's close affordance.
pub fn tab_slot_close_id(slot: &Slot) -> egui::Id {
    match slot {
        Slot::Single(TabMember::Workspace(id)) => workspace_tab_close_id(*id),
        Slot::Single(TabMember::File(id)) => file_tab_close_id(*id),
        Slot::Group { id, .. } => group_tab_close_id(*id),
    }
}

/// One slot of the strip with the tab info of its members.
struct SlotView<'a> {
    /// Index into the model's slots.
    index: usize,
    slot: &'a Slot,
    /// The presented (focused) member's workspace info.
    tab: &'a WorkspaceTabInfo,
    /// The other members in member order, each with its workspace's info.
    others: Vec<(TabMember, &'a WorkspaceTabInfo)>,
    /// The group a row of the overflow list takes its one member from.
    member_of: Option<GroupId>,
}

impl SlotView<'_> {
    /// The member the slot presents.
    fn focused(&self) -> TabMember {
        self.slot.focused()
    }

    /// The file/diff this slot's focused member presents, when it is a file
    /// member.
    fn focused_file(&self) -> Option<&crate::workbench::FileTabMember> {
        match self.focused() {
            TabMember::File(_) => self.tab.file_member.as_ref(),
            TabMember::Workspace(_) => None,
        }
    }
}

/// Widths of one slot: the focused member's plain tab, and the member icons
/// with the width of each one's target.
struct SlotPlan {
    plain: f32,
    slot: f32,
    shown: usize,
    /// Space after the last icon, so its fill's right gap equals its top gap.
    pad: f32,
}

impl SlotPlan {
    /// `limit` is the widest a group tab may be.
    fn new(view: &SlotView, layout: &Layout, limit: f32) -> Self {
        // The focused portion fits the widest member, so a swap never
        // changes the slot's width or shifts its icon cells.
        let plain_of = |member: TabMember, tab: &WorkspaceTabInfo| match member {
            TabMember::Workspace(_) => workspace_tab_width(&tab.label, layout),
            TabMember::File(_) => tab
                .file_member
                .as_ref()
                .map_or(0.0, |file| workspace_tab_width(&file.label, layout)),
        };
        let plain_min_of = |member: TabMember, tab: &WorkspaceTabInfo| match member {
            TabMember::Workspace(_) => workspace_tab_min_width(layout),
            TabMember::File(_) => {
                if tab.file_member.is_some() {
                    workspace_tab_min_width(layout)
                } else {
                    0.0
                }
            }
        };
        let members =
            || std::iter::once((view.focused(), view.tab)).chain(view.others.iter().copied());
        let (plain, slot, shown) = group_icon_plan(
            view.others.len(),
            members().map(|(m, t)| plain_of(m, t)).fold(0.0, f32::max),
            members()
                .map(|(m, t)| plain_min_of(m, t))
                .fold(0.0, f32::max),
            limit,
            layout.tab_height,
        );
        let pad = if shown > 0 {
            icon_trailing_pad(slot, layout.tab_height)
        } else {
            0.0
        };
        Self {
            plain,
            slot,
            shown,
            pad,
        }
    }

    /// Width of the member icons and the space after the last one.
    fn icon_extent(&self) -> f32 {
        self.slot * self.shown as f32 + self.pad
    }

    fn width(&self) -> f32 {
        self.plain + self.icon_extent()
    }
}

/// How many member icons fit inside `plan`.
fn other_icons_shown(view: &SlotView, plan: &SlotPlan) -> usize {
    plan.shown.min(view.others.len())
}

/// Space after the last member icon target: the fill behind an icon is
/// `min(20, slot)` square and centered in its target, so its top gap is
/// `(tab_height - fill) / 2` and its right gap `(slot - fill) / 2` plus this
/// pad, which makes the two equal: `(tab_height - slot) / 2`.
fn icon_trailing_pad(slot: f32, tab_height: f32) -> f32 {
    ((tab_height - slot) / 2.0).max(0.0)
}

/// Width of `count` icon targets of `slot` and the pad after the last one.
fn icon_extent(slot: f32, count: usize, tab_height: f32) -> f32 {
    if count == 0 {
        0.0
    } else {
        slot * count as f32 + icon_trailing_pad(slot, tab_height)
    }
}

/// The widths of a group tab: every member icon is shown. When the tab would
/// exceed `limit`, the focused member's portion shrinks first, down to
/// `plain_min`, then the icon targets from 24px to 18px, and only then do
/// trailing icons drop out (they stay reachable through the overflow list).
/// Returns the focused portion's width, an icon target's width and how many
/// icons are shown. `others` counts the members beside the focused one; the
/// width of the icons includes the pad after the last one.
fn group_icon_plan(
    others: usize,
    plain: f32,
    plain_min: f32,
    limit: f32,
    tab_height: f32,
) -> (f32, f32, usize) {
    let full = icon_extent(GROUP_ICON_EXTENT, others, tab_height);
    if plain + full <= limit {
        return (plain, GROUP_ICON_EXTENT, others);
    }
    let plain_min = plain_min.min(plain);
    if plain_min + full <= limit {
        return ((limit - full).max(plain_min), GROUP_ICON_EXTENT, others);
    }
    // `others * slot + (tab_height - slot) / 2` fills what is left.
    let slot = (limit - plain_min - tab_height / 2.0) / (others as f32 - 0.5);
    if slot >= GROUP_ICON_SLOT_MIN {
        return (plain_min, slot.min(GROUP_ICON_EXTENT), others);
    }
    let room = limit - plain_min - icon_trailing_pad(GROUP_ICON_SLOT_MIN, tab_height);
    let fits = (room / GROUP_ICON_SLOT_MIN).floor().max(0.0) as usize;
    (plain_min, GROUP_ICON_SLOT_MIN, fits.min(others))
}

/// What the tab widgets of one frame report back to `workspace_strip`.
#[derive(Default)]
struct StripFrame {
    activate: Option<WorkspaceId>,
    close: Option<WorkspaceId>,
    activate_member: Option<(TabMember, bool)>,
    close_file: Option<WorkspaceId>,
    remove_from_group: Option<TabMember>,
    ungroup: Option<GroupId>,
    launch: Option<(TabMember, crate::open_workspace::LaunchKind)>,
    drag_started: Option<DragStart>,
    drag_stopped: Option<DragSource>,
}

impl StripFrame {
    /// Whether a tab or a member icon was activated.
    fn activates(&self) -> bool {
        self.activate.is_some() || self.activate_member.is_some()
    }
}

/// A drag that just started: what it moves and where the pointer holds the
/// ghost, relative to the ghost's top-left corner.
#[derive(Debug, Clone, Copy)]
struct DragStart {
    source: DragSource,
    grab: egui::Vec2,
}

/// What a drag moves: a whole tab, or one icon of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragSource {
    Slot(SlotKey),
    Member(TabMember),
}

/// The drag in progress, kept in `ctx.data` between frames.
#[derive(Debug, Clone, Copy)]
struct TabDrag {
    source: DragSource,
    /// Where the pointer holds the ghost, from its top-left corner.
    grab: egui::Vec2,
    /// When the drag started, for the ghost's lift.
    since: f64,
    /// The tab under the pointer, so closing it mid-drag cancels the drag.
    over: Option<SlotKey>,
}

fn tab_drag_id() -> egui::Id {
    egui::Id::unique("made-tab-drag")
}

/// The slot a drag started from, and whether a member icon started it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DragOrigin {
    slot: usize,
    member: bool,
}

fn drag_origin(slots: &[Slot], source: DragSource) -> Option<DragOrigin> {
    match source {
        DragSource::Slot(key) => {
            slots
                .iter()
                .position(|slot| slot.key() == key)
                .map(|slot| DragOrigin {
                    slot,
                    member: false,
                })
        }
        DragSource::Member(member) => slots
            .iter()
            .position(|slot| matches!(slot, Slot::Group { .. }) && slot.contains(member))
            .map(|slot| DragOrigin { slot, member: true }),
    }
}

/// The drag in progress, after cancelling it on Escape, when the window loses
/// the focus, or when its source or its target tab no longer exists. Escape is
/// consumed, so the terminal and an open card never see it.
fn live_tab_drag(slots: &[Slot], ctx: &egui::Context) -> Option<TabDrag> {
    let state = ctx.data(|data| data.get_temp::<TabDrag>(tab_drag_id()))?;
    let escape = ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let target_closed = state
        .over
        .is_some_and(|key| !slots.iter().any(|slot| slot.key() == key));
    let unfocused = ctx.input(|input| input.viewport().focused == Some(false));
    if escape || unfocused || target_closed || drag_origin(slots, state.source).is_none() {
        end_tab_drag(ctx, true);
        return None;
    }
    Some(state)
}

fn end_tab_drag(ctx: &egui::Context, stop_pointer_drag: bool) {
    if stop_pointer_drag {
        ctx.stop_dragging();
    }
    ctx.data_mut(|data| data.remove::<TabDrag>(tab_drag_id()));
    ctx.data_mut(|data| data.remove::<PreviewSince>(group_preview_id()));
}

/// The layer above everything else that carries the ghost and the drop
/// feedback. Nothing registers in it, so it never takes a hit.
fn drag_layer() -> egui::LayerId {
    egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::unique("made-tab-drag-feedback"),
    )
}

/// A duration for motion: zero when the style disables animation.
pub(crate) fn motion_time(ctx: &egui::Context, seconds: f32) -> f32 {
    if ctx.global_style().animation_time > 0.0 {
        seconds
    } else {
        0.0
    }
}

/// What every tab of a frame shares: the layout metrics, the selected
/// workspace and the drag in progress.
struct StripView<'a> {
    layout: &'a Layout,
    active_member: Option<TabMember>,
    drag: DragView,
}

/// The drag facts every tab of a frame needs to paint itself.
struct DragView {
    /// Where the pointer aims at these tabs: the strip, or the overflow list.
    area: egui::Rect,
    /// The tabs are rows of the overflow list, not side by side.
    rows: bool,
    pointer: Option<egui::Pos2>,
    dimmed: Option<DragSource>,
    origin: Option<DragOrigin>,
}

/// The strip's geometry of one frame, for the drop outcome.
struct StripGeometry {
    strip: egui::Rect,
    header: egui::Rect,
    gap: f32,
    /// Visible slots, left to right: model slot index and rectangle.
    slots: Vec<(usize, egui::Rect)>,
    /// The overflow list, while it is open.
    list: Option<ListGeometry>,
}

/// The overflow list's geometry of one frame.
struct ListGeometry {
    rect: egui::Rect,
    gap: f32,
    rows: Vec<ListRow>,
}

/// One row of the overflow list.
struct ListRow {
    /// Model index of its slot.
    index: usize,
    rect: egui::Rect,
    /// It shows one member of the group at `index`, not the whole slot.
    member: bool,
}

/// What releasing the dragged tab here would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropOutcome {
    None,
    /// Insert before the slot that is at `before` now.
    Reorder {
        before: usize,
    },
    /// Group with the slot at `target`.
    Group {
        target: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DropZone {
    Before,
    Center,
    After,
}

fn drop_zone(range: egui::Rangef, at: f32) -> DropZone {
    let edge = range.span() * DROP_EDGE_SHARE;
    if at < range.min + edge {
        DropZone::Before
    } else if at > range.max - edge {
        DropZone::After
    } else {
        DropZone::Center
    }
}

/// What a zone of the slot at `index` means for a drag from `origin`.
fn zone_outcome(zone: DropZone, index: usize, origin: DragOrigin) -> DropOutcome {
    let own = index == origin.slot;
    match zone {
        _ if own && !origin.member => DropOutcome::None,
        DropZone::Before => DropOutcome::Reorder { before: index },
        DropZone::After => DropOutcome::Reorder { before: index + 1 },
        DropZone::Center if own => DropOutcome::None,
        DropZone::Center => DropOutcome::Group { target: index },
    }
}

/// The outcome for a pointer position: over a tab's outer quarter or a gap it
/// reorders, over a tab's center it groups, over empty strip space it appends
/// after the last visible tab, and outside the strip there is none. A tab
/// dragged over its own slot has no outcome; a member icon over its own group
/// has none at the center but leaves the group at either edge. Returns the
/// slot under the pointer as well.
fn drop_aim(
    pointer: Option<egui::Pos2>,
    strip: egui::Rect,
    visible: &[(usize, egui::Rect)],
    origin: DragOrigin,
) -> (DropOutcome, Option<usize>) {
    let Some(pointer) = pointer.filter(|pointer| strip.contains(*pointer)) else {
        return (DropOutcome::None, None);
    };
    let Some(last) = visible.last() else {
        return (DropOutcome::None, None);
    };
    if let Some((index, rect)) = visible
        .iter()
        .find(|(_, rect)| rect.x_range().contains(pointer.x))
    {
        let outcome = zone_outcome(drop_zone(rect.x_range(), pointer.x), *index, origin);
        return (outcome, Some(*index));
    }
    // A gap before, between or after the visible tabs: always relative to a
    // visible neighbor.
    let before = visible
        .iter()
        .find(|(_, rect)| pointer.x < rect.left())
        .map_or(last.0 + 1, |(index, _)| *index);
    (DropOutcome::Reorder { before }, None)
}

/// Where a drag aims: the outcome, the slot under the pointer with its
/// rectangle, and whether that is in the overflow list.
#[derive(Clone, Copy)]
struct DragAim {
    outcome: DropOutcome,
    over: Option<(usize, egui::Rect)>,
    in_list: bool,
}

/// The aim over the strip or, when the pointer is over it, the open overflow
/// list. A list row has the zones of a tab, top to bottom; the row of a single
/// group member is all center.
fn drag_aim(pointer: Option<egui::Pos2>, geometry: &StripGeometry, origin: DragOrigin) -> DragAim {
    let list = geometry
        .list
        .as_ref()
        .zip(pointer)
        .filter(|(list, pointer)| list.rect.contains(*pointer));
    let Some((list, pointer)) = list else {
        let (outcome, over) = drop_aim(pointer, geometry.strip, &geometry.slots, origin);
        return DragAim {
            outcome,
            over: over.and_then(|index| {
                let slot = geometry.slots.iter().find(|(slot, _)| *slot == index);
                slot.copied()
            }),
            in_list: false,
        };
    };
    let under = list
        .rows
        .iter()
        .find(|row| row.rect.y_range().contains(pointer.y));
    let outcome = match under {
        Some(row) if row.member => zone_outcome(DropZone::Center, row.index, origin),
        Some(row) => zone_outcome(drop_zone(row.rect.y_range(), pointer.y), row.index, origin),
        // A gap, or the list's edge: relative to the row below, else the last.
        None => list
            .rows
            .iter()
            .find(|row| pointer.y < row.rect.top())
            .map(|row| row.index)
            .or_else(|| list.rows.last().map(|row| row.index + 1))
            .map_or(DropOutcome::None, |before| DropOutcome::Reorder { before }),
    };
    DragAim {
        outcome,
        over: under.map(|row| (row.index, row.rect)),
        in_list: true,
    }
}

/// Whether the pointer is over the central zone of `rect`, the tab of `view`,
/// so releasing groups the dragged tab with it.
fn drag_group_target(drag: &DragView, view: &SlotView, rect: egui::Rect) -> bool {
    let (Some(pointer), Some(origin)) = (drag.pointer, drag.origin) else {
        return false;
    };
    let (range, at) = if drag.rows {
        (rect.y_range(), pointer.y)
    } else {
        (rect.x_range(), pointer.x)
    };
    origin.slot != view.index
        && drag.area.contains(pointer)
        && range.contains(at)
        && (view.member_of.is_some() || drop_zone(range, at) == DropZone::Center)
}

/// Drive the drag of one frame: start it, follow the pointer, paint the
/// insertion bar, and on release apply the outcome through the model, which
/// changes the strip model only. Returns what a release moved, and whether it
/// landed in the overflow list.
fn drive_tab_drag(
    model: &mut AppModel,
    ctx: &egui::Context,
    geometry: &StripGeometry,
    frame: &StripFrame,
) -> Option<(DragSource, bool)> {
    if let Some(DragStart { source, grab }) = frame.drag_started {
        let since = ctx.input(|input| input.time);
        ctx.data_mut(|data| {
            data.insert_temp(
                tab_drag_id(),
                TabDrag {
                    source,
                    grab,
                    since,
                    over: None,
                },
            );
        });
    }
    let mut state = ctx.data(|data| data.get_temp::<TabDrag>(tab_drag_id()))?;
    let Some(origin) = drag_origin(model.tab_slots(), state.source) else {
        end_tab_drag(ctx, true);
        return None;
    };
    let pointer = ctx.input(|input| input.pointer.latest_pos());
    let aim = drag_aim(pointer, geometry, origin);
    state.over = aim
        .over
        .and_then(|(index, _)| model.tab_slots().get(index))
        .map(Slot::key);
    ctx.data_mut(|data| data.insert_temp(tab_drag_id(), state));
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let mut moved = false;
    if frame.drag_stopped == Some(state.source) {
        moved = match (state.source, aim.outcome) {
            (_, DropOutcome::None) => false,
            (DragSource::Slot(_), DropOutcome::Reorder { before }) => {
                model.reorder_tab(origin.slot, before)
            }
            (DragSource::Slot(_), DropOutcome::Group { target }) => {
                model.group_tabs(origin.slot, target)
            }
            (DragSource::Member(member), DropOutcome::Reorder { before }) => {
                model.extract_tab_member(member, before)
            }
            (DragSource::Member(member), DropOutcome::Group { target }) => {
                model.join_tab_group(member, target)
            }
        };
    } else {
        match aim.outcome {
            DropOutcome::Reorder { before } => {
                paint_insertion_bar(ctx, geometry, before, aim.in_list)
            }
            DropOutcome::Group { .. } => {
                if let Some((_, rect)) = aim.over {
                    paint_group_target(ctx, rect);
                }
            }
            DropOutcome::None => {}
        }
    }
    if !ctx.input(|input| input.pointer.primary_down()) {
        end_tab_drag(ctx, false);
    }
    moved.then_some((state.source, aim.in_list))
}

/// The 2px `ACCENT` insertion bar at the boundary before slot `before`, or
/// after the last visible slot before it when `before` is hidden or the end.
/// In the overflow list the bar lies across the rows.
fn paint_insertion_bar(
    ctx: &egui::Context,
    geometry: &StripGeometry,
    before: usize,
    in_list: bool,
) {
    if let Some(list) = geometry.list.as_ref().filter(|_| in_list) {
        let above = list.rows.iter().find(|row| row.index == before);
        let y = match above {
            Some(row) => row.rect.top() - list.gap / 2.0,
            None => match list.rows.iter().rev().find(|row| row.index < before) {
                Some(row) => row.rect.bottom() + list.gap / 2.0,
                None => return,
            },
        };
        let Some(row) = list.rows.first() else {
            return;
        };
        ctx.layer_painter(drag_layer()).rect_filled(
            egui::Rect::from_x_y_ranges(row.rect.x_range(), (y - 1.0)..=(y + 1.0)),
            CornerRadius::ZERO,
            theme::ACCENT,
        );
        return;
    }
    let x = match geometry.slots.iter().find(|(index, _)| *index == before) {
        Some((_, rect)) => rect.left() - geometry.gap / 2.0,
        None => match geometry
            .slots
            .iter()
            .rev()
            .find(|(index, _)| *index < before)
        {
            Some((_, rect)) => rect.right() + geometry.gap / 2.0,
            None => return,
        },
    };
    let painter = ctx.layer_painter(drag_layer());
    painter.rect_filled(
        egui::Rect::from_x_y_ranges((x - 1.0)..=(x + 1.0), geometry.header.y_range()),
        CornerRadius::ZERO,
        theme::ACCENT,
    );
}

/// What the ghost of a dragged tab paints: the dragged member as its own tab,
/// and for a whole group its member icons after it.
struct GhostFace<'a> {
    member: TabMember,
    tab: &'a WorkspaceTabInfo,
    icons: Vec<GhostIcon<'a>>,
    plain: f32,
    slot: f32,
}

/// One member icon of a ghost or group-drop preview.
#[derive(Clone, Copy)]
enum GhostIcon<'a> {
    Workspace(&'a WorkspaceTabInfo),
    File {
        tab: &'a WorkspaceTabInfo,
        file: &'a crate::workbench::FileTabMember,
    },
}

fn ghost_icon<'a>(member: TabMember, tab: &'a WorkspaceTabInfo) -> GhostIcon<'a> {
    match member {
        TabMember::File(_) => match tab.file_member.as_ref() {
            Some(file) => GhostIcon::File { tab, file },
            None => GhostIcon::Workspace(tab),
        },
        TabMember::Workspace(_) => GhostIcon::Workspace(tab),
    }
}

fn paint_ghost_icon(
    ui: &mut Ui,
    rect: egui::Rect,
    icon: GhostIcon,
    color: Color32,
    cutout: Color32,
) {
    match icon {
        GhostIcon::Workspace(tab) => {
            paint_tab_leading(ui, rect, tab, color, cutout);
            paint_member_icon_status_dot(ui, rect, &tab.sessions, cutout);
        }
        GhostIcon::File { tab, file } => {
            paint_file_tab_leading(ui, rect, file, tab.ssh.as_ref(), color, cutout);
        }
    }
}

/// The plain-tab width of one member's presentation.
fn member_plain_width(member: TabMember, tab: &WorkspaceTabInfo, layout: &Layout) -> f32 {
    match member {
        TabMember::Workspace(_) => workspace_tab_width(&tab.label, layout),
        TabMember::File(_) => tab
            .file_member
            .as_ref()
            .map_or(0.0, |file| workspace_tab_width(&file.label, layout)),
    }
}

/// Paint the ghost of the dragged tab at the pointer, held at `grab` from its
/// corner: the same tab painters on an opaque selected fill with an outline
/// and a float shadow, lifting a little over `GHOST_LIFT_TIME`. It lives in
/// the drag layer, above everything, registers no widget, and stays inside
/// the window. While `below`, it is held under the strip so it does not cover
/// the group-drop target.
fn paint_drag_ghost(
    ctx: &egui::Context,
    layout: &Layout,
    face: &GhostFace,
    drag: &TabDrag,
    pointer: egui::Pos2,
    below: bool,
) {
    let grab = drag.grab;
    let time = f64::from(motion_time(ctx, GHOST_LIFT_TIME));
    let elapsed = (ctx.input(|input| input.time) - drag.since).max(0.0);
    let lift = if time <= 0.0 {
        1.0
    } else {
        let progress = (elapsed / time).clamp(0.0, 1.0) as f32;
        if progress < 1.0 {
            ctx.request_repaint();
        }
        egui::emath::easing::quadratic_in(progress)
    };
    let size = egui::vec2(
        face.plain + icon_extent(face.slot, face.icons.len(), layout.tab_height),
        layout.tab_height,
    );
    // A row of the overflow list may be wider than the tab it lifts.
    let grab = egui::vec2(grab.x.min(size.x), grab.y);
    let mut rect = egui::Rect::from_min_size(pointer - grab, size);
    if below {
        rect = rect.translate(egui::vec2(0.0, size.y + GHOST_BELOW_GAP));
    } else {
        rect = rect.translate(egui::vec2(0.0, -GHOST_LIFT * lift));
    }
    let screen = ctx.content_rect();
    rect = rect.translate(egui::vec2(
        (screen.left() - rect.left()).max(0.0) - (rect.right() - screen.right()).max(0.0),
        (screen.top() - rect.top()).max(0.0) - (rect.bottom() - screen.bottom()).max(0.0),
    ));
    let layer = drag_layer();
    let painter = ctx.layer_painter(layer);
    let mut shadow = theme::SHADOW_FLOAT;
    shadow.color = fade_color(shadow.color, lift);
    painter.add(shadow.as_shape(rect, CornerRadius::same(6)));
    painter.rect(
        rect,
        CornerRadius::same(6),
        theme::BG_TAB_SELECTED,
        Stroke::new(1.0, theme::BORDER_CONTROL),
        StrokeKind::Inside,
    );
    let mut ui = Ui::new(
        ctx.clone(),
        egui::Id::unique("made-tab-ghost"),
        UiBuilder::new().layer_id(layer).max_rect(rect),
    );
    let plain = egui::Rect::from_min_size(rect.min, egui::vec2(face.plain, rect.height()));
    paint_member_leading(
        &ui,
        tab_icon_rect(plain),
        face.member,
        face.tab,
        theme::TEXT_PRIMARY,
        theme::BG_TAB_SELECTED,
    );
    paint_member_label(&ui, plain, face.member, face.tab, true, theme::TEXT_PRIMARY);
    if matches!(face.member, TabMember::Workspace(_)) {
        paint_workspace_tab_status_dot(&ui, plain, &face.tab.sessions, 1.0);
    }
    let mut x = plain.right();
    for icon in &face.icons {
        let cell = egui::Rect::from_min_size(
            egui::pos2(x, rect.center().y - GROUP_ICON_EXTENT / 2.0),
            egui::vec2(face.slot, GROUP_ICON_EXTENT),
        );
        let icon_rect =
            egui::Rect::from_center_size(cell.center(), egui::Vec2::splat(WORKSPACE_TAB_ICON_SIZE));
        paint_ghost_icon(
            &mut ui,
            icon_rect,
            *icon,
            theme::inactive_tab_text(),
            theme::BG_TAB_SELECTED,
        );
        x += face.slot;
    }
}

#[derive(Debug, Clone, Copy)]
struct PreviewSince {
    target: SlotKey,
    since: f64,
}

fn group_preview_id() -> egui::Id {
    egui::Id::unique("made-group-preview")
}

/// How far the group-drop preview of `target` has faded in, eased; `0` and
/// the memory cleared when there is no target. A new target starts over.
fn group_preview_progress(ctx: &egui::Context, target: Option<SlotKey>) -> f32 {
    let Some(target) = target else {
        ctx.data_mut(|data| data.remove::<PreviewSince>(group_preview_id()));
        return 0.0;
    };
    let now = ctx.input(|input| input.time);
    let since = match ctx.data(|data| data.get_temp::<PreviewSince>(group_preview_id())) {
        Some(known) if known.target == target => known.since,
        _ => {
            ctx.data_mut(|data| {
                data.insert_temp(group_preview_id(), PreviewSince { target, since: now });
            });
            now
        }
    };
    let time = f64::from(motion_time(ctx, GROUP_PREVIEW_TIME));
    if time <= 0.0 {
        return 1.0;
    }
    let progress = ((now - since) / time).clamp(0.0, 1.0) as f32;
    if progress < 1.0 {
        ctx.request_repaint();
    }
    egui::emath::easing::quadratic_out(progress)
}

/// The preview of a group drop: the leading icons of everything that would
/// join, faded at the target's right edge where they will land, over a patch
/// of the target's fill that hides its label end, dots and close. The target
/// keeps its size.
fn paint_group_preview(
    ctx: &egui::Context,
    target: egui::Rect,
    moving: &[GhostIcon],
    progress: f32,
) {
    if moving.is_empty() || progress <= 0.0 {
        return;
    }
    // At most half the target, 4px of it padding: icon targets shrink to 18px
    // and then only as many icons as fit are shown, the first always.
    let room = target.width() * 0.5 - 4.0;
    let slot = (room / moving.len() as f32).clamp(GROUP_ICON_SLOT_MIN, GROUP_ICON_EXTENT);
    let pad = icon_trailing_pad(slot, target.height());
    let shown = (((room - pad) / slot).floor() as usize).clamp(1, moving.len());
    let moving = &moving[..shown];
    let icons_left = target.right() - icon_extent(slot, shown, target.height());
    let patch = egui::Rect::from_min_max(
        egui::pos2((icons_left - 4.0).max(target.left()), target.top()),
        target.right_bottom(),
    );
    let layer = drag_layer();
    ctx.layer_painter(layer).rect_filled(
        patch,
        CornerRadius::same(6),
        fade_color(theme::ACCENT_TINT, progress),
    );
    let mut ui = Ui::new(
        ctx.clone(),
        egui::Id::unique("made-group-preview-icons"),
        UiBuilder::new().layer_id(layer).max_rect(patch),
    );
    ui.set_opacity(GROUP_PREVIEW_OPACITY * progress);
    let mut x = icons_left;
    for icon in moving {
        let cell = egui::Rect::from_min_size(
            egui::pos2(x, target.center().y - GROUP_ICON_EXTENT / 2.0),
            egui::vec2(slot, GROUP_ICON_EXTENT),
        );
        let rect =
            egui::Rect::from_center_size(cell.center(), egui::Vec2::splat(WORKSPACE_TAB_ICON_SIZE));
        paint_ghost_icon(
            &mut ui,
            rect,
            *icon,
            theme::TEXT_PRIMARY,
            theme::ACCENT_TINT,
        );
        x += slot;
    }
}

/// The `ACCENT` outline of the tab that releasing would group with. It sits in
/// the drag layer, above the ghost, so the target stays unmistakable where the
/// ghost covers it; the tab's own `ACCENT_TINT` fill lies beneath.
fn paint_group_target(ctx: &egui::Context, rect: egui::Rect) {
    ctx.layer_painter(drag_layer()).rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(2.0, theme::ACCENT),
        StrokeKind::Inside,
    );
}

fn group_refocus_id() -> egui::Id {
    egui::Id::unique("made-group-refocus")
}

/// Give a group tab the keyboard focus a member activated by the keyboard
/// took, once the selection reset of the swap has run.
fn track_group_focus(ctx: &egui::Context) {
    if let Some(id) = ctx.data(|data| data.get_temp::<egui::Id>(group_refocus_id())) {
        ctx.data_mut(|data| data.remove::<egui::Id>(group_refocus_id()));
        ctx.memory_mut(|memory| memory.request_focus(id));
    }
}

/// Keep keyboard focus on `slot_id` across the focus reset triggered by a
/// workspace/surface swap.
fn keep_slot_focus(ctx: &egui::Context, slot_id: egui::Id) {
    ctx.data_mut(|data| data.insert_temp(group_refocus_id(), slot_id));
}

/// The context menu of a tab or group member icon, opened by secondary click,
/// the Menu key or Shift+F10 on the focused element. A primary click neither
/// opens nor toggles it. A pointer-opened menu stays where it opened; one
/// opened by keyboard anchors to the widget. It opens a Terminal or a detected
/// TUI in the tab's folder and, in a group, removes the member or ungroups.
fn tab_context_menu(
    response: &egui::Response,
    tab: &WorkspaceTabInfo,
    member: TabMember,
    group: Option<GroupId>,
    frame: &mut StripFrame,
) {
    if tab.launch_kinds.is_empty() && group.is_none() {
        return;
    }
    let keyboard = response.has_focus()
        && response.ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Menu,
                        pressed: true,
                        ..
                    } | egui::Event::Key {
                        key: egui::Key::F10,
                        pressed: true,
                        modifiers: egui::Modifiers { shift: true, .. },
                        ..
                    }
                )
            })
        });
    let pointer = response.secondary_clicked();
    let popup_id = response.id.with("made-tab-menu");
    let from_keyboard_id = popup_id.with("keyboard");
    if keyboard || pointer {
        response
            .ctx
            .data_mut(|data| data.insert_temp(from_keyboard_id, keyboard && !pointer));
    }
    let anchored_to_widget = response
        .ctx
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
        ui.set_min_width(148.0);
        if let Some(group) = group {
            let item = theme::ghost_action(
                ui,
                tab_menu_remove_id(),
                "Remove from group",
                false,
                26.0,
                theme::BG_CARD,
            );
            if item.activated {
                frame.remove_from_group = Some(member);
                ui.close();
            }
            let item = theme::ghost_action(
                ui,
                tab_menu_ungroup_id(),
                "Ungroup",
                false,
                26.0,
                theme::BG_CARD,
            );
            if item.activated {
                frame.ungroup = Some(group);
                ui.close();
            }
        }
        let caption = (!tab.launch_kinds.is_empty())
            .then(|| theme::menu_section_caption(ui, TAB_MENU_OPEN_CAPTION));
        for kind in &tab.launch_kinds {
            let leading = match kind {
                crate::open_workspace::LaunchKind::Terminal => {
                    theme::MenuLeading::Glyph(theme::IconGlyph::Terminal)
                }
                crate::open_workspace::LaunchKind::Tui(tui) => mark_leading(tui.descriptor().mark),
            };
            let name = format!("Open {} in current path", kind.label());
            let item = theme::menu_action(
                ui,
                tab_menu_launch_id(*kind),
                leading,
                (kind.label(), &name),
                26.0,
                theme::BG_CARD,
            );
            if item.activated {
                frame.launch = Some((member, *kind));
                ui.close();
            }
        }
        if let Some(end) = caption {
            theme::paint_menu_section_rule(ui, end);
        }
    });
}

/// The caption over the tab context menu's Terminal and TUI items.
const TAB_MENU_OPEN_CAPTION: &str = "Open in current path";

/// Paint a tab's leading icon: the program mark or the terminal glyph, and the
/// SSH host badge on a remote tab. `cutout` is the fill behind the badge.
fn paint_tab_leading(
    ui: &Ui,
    icon_rect: egui::Rect,
    tab: &WorkspaceTabInfo,
    color: Color32,
    cutout: Color32,
) {
    if let Some(brand) = &tab.brand {
        match mark_leading(brand.entry.descriptor().mark) {
            theme::MenuLeading::Image { uri, bytes } => {
                egui::Image::from_bytes(uri, bytes).paint_at(ui, icon_rect);
            }
            theme::MenuLeading::Glyph(glyph) => {
                theme::paint_icon(ui.painter(), icon_rect, glyph, color);
            }
        }
    } else {
        theme::paint_icon(ui.painter(), icon_rect, theme::IconGlyph::Terminal, color);
    }
    if let Some(host) = &tab.ssh {
        ui.painter().extend(theme::ssh_tab_badge_shapes(
            ssh_tab_badge_center(icon_rect),
            host.state,
            cutout,
            color,
        ));
    }
}

/// The rectangle of a tab's 16px leading icon inside its plain portion.
fn tab_icon_rect(plain: egui::Rect) -> egui::Rect {
    egui::Rect::from_center_size(
        egui::pos2(
            plain.left() + WORKSPACE_TAB_INSET + WORKSPACE_TAB_ICON_SIZE * 0.5,
            plain.center().y,
        ),
        egui::Vec2::splat(WORKSPACE_TAB_ICON_SIZE),
    )
}

/// Paint a coupled file or diff member's leading icon: its Material Icon Theme
/// file icon, a git badge for a diff, and the owning workspace's SSH host badge
/// when remote.
fn paint_file_tab_leading(
    ui: &Ui,
    icon_rect: egui::Rect,
    file: &crate::workbench::FileTabMember,
    ssh: Option<&TabHost>,
    color: Color32,
    cutout: Color32,
) {
    if let Some(icon) =
        crate::explorer_icons::resolve(&file.label, made_explorer::tree::EntryKind::File, false)
    {
        egui::Image::from_bytes(icon.uri(), icon.bytes()).paint_at(ui, icon_rect);
    } else {
        theme::paint_icon(ui.painter(), icon_rect, theme::IconGlyph::Folders, color);
    }
    if file.is_diff {
        ui.painter().extend(theme::git_tab_badge_shapes(
            git_tab_badge_center(icon_rect, ssh.is_some()),
            cutout,
            color,
        ));
    }
    if let Some(host) = ssh {
        ui.painter().extend(theme::ssh_tab_badge_shapes(
            ssh_tab_badge_center(icon_rect),
            host.state,
            cutout,
            color,
        ));
    }
}

/// Paint a tab's label text inside its plain portion.
fn paint_tab_label_text(ui: &Ui, plain: egui::Rect, label: &str, active: bool, color: Color32) {
    let font = FontId::proportional(if active {
        theme::TAB_SELECTED_FONT_SIZE
    } else {
        theme::TAB_FONT_SIZE
    });
    let label_width = workspace_tab_label_width(plain.width());
    let job = theme::ellipsized_job(sanitize_display(label, 80), font, color, label_width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        egui::pos2(
            plain.left() + WORKSPACE_TAB_INSET + WORKSPACE_TAB_ICON_SLOT,
            plain.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
}

/// Accessible name for a coupled file or diff member.
fn file_member_accessible_name(
    file: &crate::workbench::FileTabMember,
    ssh: Option<&TabHost>,
) -> String {
    let mut name = format!("{} ({})", sanitize_display(&file.label, 80), file.mode);
    if file.dirty {
        name.push_str(", Unsaved changes");
    }
    if let Some(host) = ssh {
        name.push_str(" on SSH host ");
        name.push_str(&sanitize_display(&host.name, 80));
    }
    name
}

/// One member icon of a group tab: a 24px-high target around the member's
/// leading icon, for a workspace terminal member and a file/diff member
/// alike. A click or Enter or Space focuses the member; a drag extracts it.
/// Hovering paints a rounded fill behind the icon and never recolors it.
/// `fade` is the opacity of a swap motion's fade-in, `1` at rest.
#[allow(clippy::too_many_arguments)]
fn member_icon_ui(
    ui: &mut Ui,
    rect: egui::Rect,
    member: TabMember,
    tab: &WorkspaceTabInfo,
    group: GroupId,
    slot_id: egui::Id,
    (tab_fill, fade): (Color32, f32),
    strip: &StripView,
    frame: &mut StripFrame,
) {
    let response = ui.interact(rect, tab_member_icon_id(member), Sense::click_and_drag());
    let hovered = response.hovered();
    let focused = response.has_focus();
    let outer_opacity = ui.opacity();
    if strip.drag.dimmed == Some(DragSource::Member(member)) {
        ui.set_opacity(0.5);
    }
    // The member that just lost the focus fades in where it landed.
    ui.multiply_opacity(fade);
    let cutout = tab_fill;
    let backdrop = if hovered {
        member_icon_backdrop(cutout)
    } else {
        cutout
    };
    let fill = egui::Rect::from_center_size(
        rect.center(),
        egui::Vec2::splat(rect.width().min(MEMBER_ICON_FILL)),
    );
    let outer_clip = ui.clip_rect();
    if hovered {
        ui.painter()
            .rect_filled(fill, CornerRadius::same(4), backdrop);
        // The badge and status-dot cutout rings stay inside the fill they match.
        ui.set_clip_rect(outer_clip.intersect(fill));
    }
    let icon_rect =
        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(WORKSPACE_TAB_ICON_SIZE));
    let color = theme::inactive_tab_text();
    paint_member_leading(ui, icon_rect, member, tab, color, backdrop);
    if matches!(member, TabMember::Workspace(_)) {
        paint_member_icon_status_dot(ui, icon_rect, &tab.sessions, backdrop);
    }
    ui.set_clip_rect(outer_clip);
    let accessible = match (member, &tab.file_member) {
        (TabMember::File(_), Some(file)) => file_member_accessible_name(file, tab.ssh.as_ref()),
        _ => workspace_tab_name(tab, sessions_status_word(&tab.sessions)),
    };
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, accessible.clone()));
    if response.drag_started_by(egui::PointerButton::Primary) {
        // The ghost is the member's own tab, held by its leading icon.
        let held = ui
            .input(|input| input.pointer.press_origin())
            .unwrap_or(rect.center())
            - rect.center();
        frame.drag_started = Some(DragStart {
            source: DragSource::Member(member),
            grab: egui::vec2(
                WORKSPACE_TAB_INSET + WORKSPACE_TAB_ICON_SIZE * 0.5,
                strip.layout.tab_height / 2.0,
            ) + held,
        });
    }
    if response.drag_stopped() {
        frame.drag_stopped = Some(DragSource::Member(member));
    }
    let keyboard = keyboard_activation(ui, &response);
    if response.clicked() || keyboard {
        frame.activate_member = Some((member, keyboard));
        if keyboard {
            keep_slot_focus(ui.ctx(), slot_id);
        }
    }
    tab_context_menu(&response, tab, member, Some(group), frame);
    response.on_hover_ui(|ui| tab_tooltip_ui(ui, tab, member));
    ui.set_opacity(outer_opacity);
    if focused {
        theme::paint_inside_focus_ring(ui.painter(), rect, CornerRadius::same(4));
    }
}

/// Paint a tab's label inside its plain portion, ellipsized to its width.
fn paint_tab_label(
    ui: &Ui,
    plain: egui::Rect,
    tab: &WorkspaceTabInfo,
    active: bool,
    color: Color32,
) {
    paint_tab_label_text(ui, plain, &tab.label, active, color);
}

/// Paint one member's leading icon: its workspace program mark/terminal
/// glyph, or its file/diff icon with the workspace's SSH badge.
fn paint_member_leading(
    ui: &Ui,
    icon_rect: egui::Rect,
    member: TabMember,
    tab: &WorkspaceTabInfo,
    color: Color32,
    cutout: Color32,
) {
    match member {
        TabMember::Workspace(_) => paint_tab_leading(ui, icon_rect, tab, color, cutout),
        TabMember::File(_) => match tab.file_member.as_ref() {
            Some(file) => {
                paint_file_tab_leading(ui, icon_rect, file, tab.ssh.as_ref(), color, cutout)
            }
            None => paint_tab_leading(ui, icon_rect, tab, color, cutout),
        },
    }
}

/// Paint one member's label inside its plain portion.
fn paint_member_label(
    ui: &Ui,
    plain: egui::Rect,
    member: TabMember,
    tab: &WorkspaceTabInfo,
    active: bool,
    color: Color32,
) {
    match member {
        TabMember::Workspace(_) => paint_tab_label(ui, plain, tab, active, color),
        TabMember::File(_) => match tab.file_member.as_ref() {
            Some(file) => paint_tab_label_text(ui, plain, &file.label, active, color),
            None => paint_tab_label(ui, plain, tab, active, color),
        },
    }
}

/// Run `paint` with its opacity multiplied by `factor`.
fn with_opacity(ui: &mut Ui, factor: f32, paint: impl FnOnce(&mut Ui)) {
    let outer = ui.opacity();
    ui.multiply_opacity(factor);
    paint(ui);
    ui.set_opacity(outer);
}

/// Opaque `over` mixed into `under` by `share`.
fn blend(under: Color32, over: Color32, share: f32) -> Color32 {
    let mix = |under: u8, over: u8| {
        (f32::from(under) * (1.0 - share) + f32::from(over) * share).round() as u8
    };
    Color32::from_rgb(
        mix(under.r(), over.r()),
        mix(under.g(), over.g()),
        mix(under.b(), over.b()),
    )
}

/// The fill behind a hovered member icon, over a tab painted with `under`.
/// `BORDER_CONTROL` at a share keeps the fill clear of the idle, hover and
/// selected tab fills, which `BG_HOVER` is not.
fn member_icon_backdrop(under: Color32) -> Color32 {
    blend(under, theme::BORDER_CONTROL, MEMBER_ICON_HOVER_SHARE)
}

/// The hairline between a group's open tab and its icons, over `under`.
fn group_separator_color(under: Color32) -> Color32 {
    blend(under, theme::BORDER_CONTROL, GROUP_SEPARATOR_SHARE)
}

/// A focus swap in a group tab: the member that was focused, and how far the
/// motion has come, eased.
struct SwapMotion {
    old: TabMember,
    progress: f32,
}

#[derive(Debug, Clone, Copy)]
struct SwapAnim {
    old: TabMember,
    new: TabMember,
    start: f64,
}

/// What a group looked like the last frame: its focus and member order.
#[derive(Debug, Clone)]
struct GroupMemo {
    focused: TabMember,
    members: Vec<TabMember>,
}

/// The strip's swap bookkeeping, one `ctx.data` entry holding exactly the
/// groups of the last frame, so closed groups leave no entry behind.
#[derive(Debug, Clone, Default)]
struct SwapState {
    groups: Vec<(GroupId, GroupMemo)>,
    anims: Vec<(GroupId, SwapAnim)>,
}

fn swap_state_id() -> egui::Id {
    egui::Id::unique("made-group-swaps")
}

/// Whether `members` is `before` with `old` and `new` exchanged, which is
/// what activating a member does; a merge or a removal is not.
fn exchanged(before: &[TabMember], members: &[TabMember], old: TabMember, new: TabMember) -> bool {
    before.len() == members.len()
        && before.iter().zip(members).all(|(was, now)| {
            if *was == old {
                *now == new
            } else if *was == new {
                *now == old
            } else {
                now == was
            }
        })
}

/// Start the motion of a group whose focus moved by swapping two members, and
/// drop motions whose group or members changed or that ran their course. With
/// animation disabled in the style nothing starts.
fn track_focus_swaps(ctx: &egui::Context, slots: &[Slot]) {
    let now = ctx.input(|input| input.time);
    let enabled = motion_time(ctx, 1.0) > 0.0;
    let before = ctx
        .data(|data| data.get_temp::<SwapState>(swap_state_id()))
        .unwrap_or_default();
    let mut next = SwapState::default();
    for slot in slots {
        let Slot::Group {
            id,
            members,
            focused,
        } = slot
        else {
            continue;
        };
        let mut anim = before
            .anims
            .iter()
            .find(|(group, _)| group == id)
            .map(|(_, anim)| *anim);
        let was = before
            .groups
            .iter()
            .find(|(group, _)| group == id)
            .map(|(_, memo)| memo);
        if let Some(was) = was.filter(|was| enabled && was.focused != *focused) {
            if exchanged(&was.members, members, was.focused, *focused) {
                anim = Some(SwapAnim {
                    old: was.focused,
                    new: *focused,
                    start: now,
                });
            }
        }
        let anim = anim.filter(|anim| {
            anim.new == *focused && members.contains(&anim.old) && now - anim.start < SWAP_TIME
        });
        next.groups.push((
            *id,
            GroupMemo {
                focused: *focused,
                members: members.clone(),
            },
        ));
        next.anims.extend(anim.map(|anim| (*id, anim)));
    }
    ctx.data_mut(|data| data.insert_temp(swap_state_id(), next));
}

/// The running focus-swap motion of `group`, if any. Asks for the next frame
/// while it runs, and only then.
fn swap_motion(ctx: &egui::Context, group: GroupId) -> Option<SwapMotion> {
    let state = ctx.data(|data| data.get_temp::<SwapState>(swap_state_id()))?;
    let anim = state
        .anims
        .iter()
        .find(|(id, _)| *id == group)
        .map(|(_, anim)| *anim)?;
    let elapsed = ctx.input(|input| input.time) - anim.start;
    ctx.request_repaint();
    Some(SwapMotion {
        old: anim.old,
        progress: egui::emath::easing::quadratic_out((elapsed / SWAP_TIME).clamp(0.0, 1.0) as f32),
    })
}

/// Enter or Space on the focused widget.
fn keyboard_activation(ui: &Ui, response: &egui::Response) -> bool {
    response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        })
}

/// Paint a tab's one status dot at its right end, `fade` opaque.
fn paint_workspace_tab_status_dot(
    ui: &Ui,
    tab: egui::Rect,
    sessions: &[SessionActivity],
    fade: f32,
) {
    if let Some(activity) = most_urgent_status(sessions).filter(|_| fade > 0.0) {
        let center = egui::pos2(
            tab.right() - WORKSPACE_TAB_STATUS_CORNER_INSET,
            tab.center().y,
        );
        paint_status_dot(ui, center, activity, fade);
    }
}

/// Paint and interact with one slot of the strip: a plain tab, or a group tab
/// that shows its focused member as its plain tab followed by the other
/// members' icons. Returns the slot's rectangle.
fn workspace_tab_ui(
    ui: &mut Ui,
    view: &SlotView,
    plan: &SlotPlan,
    strip: &StripView,
    (focus_cycle, position): (&[egui::Id], usize),
    frame: &mut StripFrame,
) -> egui::Rect {
    let StripView {
        layout,
        active_member,
        drag,
        ..
    } = strip;
    let tab = view.tab;
    let group = match view.slot {
        Slot::Group { id, .. } => Some(*id),
        Slot::Single(_) => None,
    };
    let focused_member = view.focused();
    let active = *active_member == Some(focused_member);
    let focused_file = view.focused_file();
    let file_focused = focused_file.is_some();
    let icons = &view.others[..other_icons_shown(view, plan)];
    let width = plan.width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, layout.tab_height), Sense::hover());
    // The focused member paints and acts as its plain tab in the leading
    // portion; the member icons occupy the remainder.
    let plain = egui::Rect::from_min_max(
        rect.min,
        egui::pos2(rect.right() - plan.icon_extent(), rect.bottom()),
    );
    let source = match view.member_of {
        Some(_) => DragSource::Member(focused_member),
        None => DragSource::Slot(view.slot.key()),
    };
    let outer_opacity = ui.opacity();
    if drag.dimmed == Some(source) {
        ui.set_opacity(0.5);
    }
    // Click and drag on the body and on the close target: a click-only close
    // above the body would hand a drag that starts on it to the body.
    let response = ui.interact(plain, tab_slot_id(view.slot), Sense::click_and_drag());
    let close_rect = egui::Rect::from_center_size(
        egui::pos2(plain.right() - 13.0, plain.center().y),
        egui::vec2(24.0, layout.tab_height.max(24.0)),
    );
    let close_label = match focused_file {
        Some(file) if file.is_diff => "Close diff",
        Some(_) => "Close file",
        None => "Close workspace",
    };
    let close_response = ui
        .interact(
            close_rect,
            tab_slot_close_id(view.slot),
            Sense::click_and_drag(),
        )
        .on_hover_text(close_label);
    if response.drag_started_by(egui::PointerButton::Primary) {
        let press = ui
            .input(|input| input.pointer.press_origin())
            .unwrap_or(rect.center());
        frame.drag_started = Some(DragStart {
            source,
            grab: press - rect.min,
        });
    }
    if response.drag_stopped() {
        frame.drag_stopped = Some(source);
    }
    // The close affordance is part of the tab's pointer-over state: hovering
    // only the X still applies the parent tab hover fill and label, but the parent
    // path tooltip is suppressed so the close tooltip is the one shown.
    let close_hovered = close_response.hovered();
    let hovered = response.hovered() || close_hovered;
    let close_visible = hovered || response.has_focus() || close_response.has_focus();
    let close_reveal = ui.ctx().animate_bool_with_time_and_easing(
        tab_slot_id(view.slot).with("close-reveal"),
        close_visible,
        WORKSPACE_TAB_CLOSE_FADE_TIME,
        egui::emath::easing::quadratic_out,
    );
    let group_target = drag_group_target(drag, view, rect);
    let fill = if group_target {
        theme::ACCENT_TINT
    } else if active {
        theme::BG_TAB_SELECTED
    } else if hovered {
        theme::BG_TAB_HOVER
    } else {
        theme::BG_TAB_IDLE
    };
    let stroke = if active {
        theme::workspace_tab_stroke()
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    let status = sessions_status_word(&tab.sessions);
    response.widget_info(|| {
        let name = match focused_file {
            Some(file) => file_member_accessible_name(file, tab.ssh.as_ref()),
            None => workspace_tab_name(tab, status),
        };
        egui::WidgetInfo::selected(egui::Role::Tab, true, active, name)
    });
    close_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, close_label));
    let color = if active || hovered {
        theme::TEXT_PRIMARY
    } else {
        theme::inactive_tab_text()
    };
    let icon_rect = tab_icon_rect(plain);
    // The SSH badge's cutout ring takes the tab's own fill; the idle fill is
    // translucent, so its opaque backdrop stands in.
    let cutout = if group_target {
        theme::ACCENT_TINT
    } else if active {
        theme::BG_TAB_SELECTED
    } else if hovered {
        theme::BG_TAB_HOVER
    } else {
        theme::BG_CLEAR_SOLID
    };
    // A focus swap: the previous focus fades out here while its icon fades in
    // where the activated icon was, and the label crossfades.
    let swap = group
        .and_then(|group| swap_motion(ui.ctx(), group))
        .and_then(|swap| {
            let old = view.others.iter().find(|(member, _)| *member == swap.old)?;
            Some((*old, swap.progress))
        });
    match swap {
        Some(((old_member, old_tab), progress)) => {
            with_opacity(ui, 1.0 - progress, |ui| {
                paint_member_leading(ui, icon_rect, old_member, old_tab, color, cutout);
                paint_member_label(ui, plain, old_member, old_tab, active, color);
            });
            with_opacity(ui, progress, |ui| {
                paint_member_label(ui, plain, focused_member, tab, active, color)
            });
        }
        None => {
            paint_member_leading(ui, icon_rect, focused_member, tab, color, cutout);
            paint_member_label(ui, plain, focused_member, tab, active, color);
        }
    }
    let dot_fade = 1.0 - close_reveal;
    if !file_focused && dot_fade > 0.0 {
        paint_workspace_tab_status_dot(ui, plain, &tab.sessions, dot_fade);
    }
    if close_reveal > 0.0 {
        let close_color = if close_hovered {
            theme::ERROR
        } else {
            theme::inactive_icon_color()
        };
        ui.painter().text(
            close_rect.center(),
            Align2::CENTER_CENTER,
            "×",
            FontId::proportional(theme::CLOSE_GLYPH_SIZE),
            fade_color(close_color, close_reveal),
        );
    }
    if plan.shown > 0 {
        let mut x = plain.right();
        let cell = |x: f32| {
            egui::Rect::from_min_size(
                egui::pos2(x, rect.center().y - GROUP_ICON_EXTENT / 2.0),
                egui::vec2(plan.slot, GROUP_ICON_EXTENT),
            )
        };
        // A short hairline tells the open tab from the icons of the others. It
        // lies in the open tab's last point, clear of a hovered icon's fill.
        ui.painter().rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(plain.right() - 0.5, plain.center().y),
                egui::vec2(1.0, GROUP_SEPARATOR_HEIGHT),
            ),
            CornerRadius::ZERO,
            group_separator_color(cutout),
        );
        if let Some(group) = group {
            let mut from = None;
            for (member, icon_tab) in icons {
                let rect = cell(x);
                if swap.is_some_and(|((old, _), _)| old == *member) {
                    from = Some(rect.center());
                }
                let fade = swap
                    .filter(|((old, _), _)| old == member)
                    .map_or(1.0, |(_, progress)| progress);
                member_icon_ui(
                    ui,
                    rect,
                    *member,
                    icon_tab,
                    group,
                    tab_slot_id(view.slot),
                    (cutout, fade),
                    strip,
                    frame,
                );
                x += plan.slot;
            }
            // The activated member's icon slides from where it was to the leading
            // slot, over the fading ones.
            if let Some((_, progress)) = swap {
                let from = from.unwrap_or(egui::pos2(plain.right(), plain.center().y));
                let center = from.lerp(icon_rect.center(), progress);
                let slide = egui::Rect::from_center_size(center, icon_rect.size());
                let tone = theme::inactive_tab_text().lerp_to_gamma(color, progress);
                paint_member_leading(ui, slide, focused_member, tab, tone, cutout);
            }
        }
    }
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, CornerRadius::same(6), theme::BG_CLEAR);
    }
    if close_response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), close_rect.shrink(1.0), CornerRadius::same(4));
    }
    ui.set_opacity(outer_opacity);
    let tab_response = if close_hovered {
        response
    } else {
        let shown = match focused_file {
            Some(_) => TabMember::File(tab.id),
            None => TabMember::Workspace(tab.id),
        };
        response.on_hover_ui(|ui| tab_tooltip_ui(ui, tab, shown))
    };
    tab_context_menu(
        &tab_response,
        tab,
        focused_member,
        view.member_of.or(group),
        frame,
    );
    let keyboard = keyboard_activation(ui, &tab_response);
    let close_keyboard = keyboard_activation(ui, &close_response);
    if tab_response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
        })
    {
        if file_focused {
            frame.close_file = Some(tab.id);
        } else {
            frame.close = Some(tab.id);
        }
        return rect;
    }
    if tab_response.has_focus() {
        let step = if ui.input(|input| input.key_pressed(egui::Key::ArrowLeft)) {
            Some(-1isize)
        } else if ui.input(|input| input.key_pressed(egui::Key::ArrowRight)) {
            Some(1isize)
        } else {
            None
        };
        if let Some(step) = step {
            let next = (position as isize + step).rem_euclid(focus_cycle.len() as isize) as usize;
            ui.memory_mut(|memory| memory.request_focus(focus_cycle[next]));
        }
    }
    if (tab_response.clicked() || keyboard) && !close_keyboard {
        // A file member's tab body activates the member itself, and so does
        // a terminal tab whose workspace's file member lives in another
        // slot: either workspace may currently show the other surface.
        let file_elsewhere = tab.file_member.is_some()
            && !view
                .others
                .iter()
                .any(|(member, _)| matches!(member, TabMember::File(id) if *id == tab.id));
        match focused_member {
            TabMember::File(_) => {
                frame.activate_member = Some((focused_member, keyboard));
            }
            TabMember::Workspace(_) if file_elsewhere => {
                frame.activate_member = Some((focused_member, keyboard));
            }
            TabMember::Workspace(_) => {
                frame.activate = Some(tab.id);
            }
        }
    }
    if close_response.clicked() || close_keyboard {
        if file_focused {
            frame.close_file = Some(tab.id);
        } else {
            frame.close = Some(tab.id);
        }
    }
    rect
}

struct DiagnosticsUiCache {
    signature: u64,
    snapshot: DiagnosticsSnapshot,
    bridge_stats: String,
    log_path: String,
    copy: String,
}

struct DiagnosticsMetricsCache {
    bucket: u64,
    text: String,
}

fn diagnostics_cache_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-diagnostics-cache", pane_id))
}

/// About's Browser section, as read when About opened.
#[derive(Debug, Clone, Default)]
struct AboutBrowserUi {
    browser: Option<crate::browser::AboutBrowser>,
    /// The user must confirm before the download is removed.
    confirming: bool,
    arming: Arming,
    error: Option<String>,
}

/// Side of the Browser row's icon buttons.
const BROWSER_ROW_HEIGHT: f32 = 24.0;

impl AboutBrowserUi {
    fn height(&self) -> f32 {
        if self.browser.is_none() {
            return 0.0;
        }
        let error = if self.error.is_some() { 24.0 } else { 0.0 };
        BROWSER_ROW_HEIGHT + 10.0 + error
    }
}

/// What the user asked of About's Browser section.
#[derive(Debug, Clone, Copy)]
enum BrowserAction {
    AskAgain,
    Uninstall,
}

/// The browser's version, and the ways to remove the downloaded one or to go
/// back to it.
fn browser_section(
    ui: &mut Ui,
    state: &mut AboutBrowserUi,
    layout: &Layout,
) -> Option<BrowserAction> {
    let browser = state.browser.as_ref()?;
    let id = about_browser_id();
    let confirming = state.confirming;
    let trash_reveal = row_button_reveal(ui, id.with("trash"), browser.downloaded && !confirming);
    let confirm_reveal = row_button_reveal(ui, id.with("answer"), confirming);
    let mut asked = None;
    ui.horizontal(|ui| {
        ui.set_min_height(BROWSER_ROW_HEIGHT);
        ui.label(theme::mono("BROWSER", 10.0, theme::TEXT_TERTIARY));
        ui.label(theme::micro(&browser.version));
        ui.spacing_mut().item_spacing.x = 2.0;
        let button = egui::Vec2::splat(BROWSER_ROW_HEIGHT);
        if confirming {
            // Over the bin's place, so that a double click does nothing.
            ui.add_space(6.0);
            ui.label(theme::micro("Uninstall?").color(theme::TEXT_PRIMARY))
                .on_hover_text("The next use asks which browser to use");
            let (confirm, _) = ui.allocate_exact_size(button, Sense::hover());
            let confirmed = armed_row_button(
                ui,
                RowButton {
                    id: id.with("confirm"),
                    rect: confirm,
                    glyph: theme::IconGlyph::Check,
                    name: "Confirm uninstall",
                    tooltip: None,
                    tone: theme::ACCENT,
                    enabled: true,
                    reveal: confirm_reveal,
                },
                &browser.version,
                &mut state.arming,
            );
            let (cancel, _) = ui.allocate_exact_size(button, Sense::hover());
            let cancelled = row_button(
                ui,
                RowButton {
                    id: id.with("cancel"),
                    rect: cancel,
                    glyph: theme::IconGlyph::Close,
                    name: "Cancel",
                    tooltip: None,
                    tone: theme::ERROR,
                    enabled: true,
                    reveal: confirm_reveal,
                },
            );
            if confirmed {
                asked = Some(BrowserAction::Uninstall);
            }
            state.confirming = !(confirmed || cancelled);
        } else if browser.downloaded {
            let (trash, _) = ui.allocate_exact_size(button, Sense::hover());
            if row_button(
                ui,
                RowButton {
                    id: id.with("uninstall"),
                    rect: trash,
                    glyph: theme::IconGlyph::Trash,
                    name: "Uninstall browser",
                    tooltip: None,
                    tone: theme::ERROR,
                    enabled: true,
                    reveal: trash_reveal,
                },
            ) {
                state.confirming = true;
                state.error = None;
                ui.memory_mut(|memory| memory.request_focus(id.with("confirm")));
            }
        } else if browser.refused {
            let label = "Switch to Chrome for Testing";
            if theme::ghost_button(ui, label, false, layout.button_height).clicked() {
                asked = Some(BrowserAction::AskAgain);
            }
        }
    });
    if let Some(error) = &state.error {
        ui.label(theme::micro(error).color(theme::ERROR));
    }
    asked
}

fn about_browser_id() -> egui::Id {
    egui::Id::unique("made-about-browser")
}

fn about_open_id() -> egui::Id {
    egui::Id::unique("made-about-open")
}

/// Smooth reveal time for the About diagnostics detail.
const ABOUT_REVEAL_TIME: f32 = 0.22;
/// Gap between the title-bar band and the expanded About card; more than the
/// 5px pointer margin egui keeps around a window.
const ABOUT_BAND_CLEARANCE: f32 = 8.0;

fn diagnostics_metrics_cache_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-diagnostics-metrics", pane_id))
}

fn diagnostics_metrics_bucket(ctx: &egui::Context) -> u64 {
    (ctx.input(|input| input.time) * 4.0).floor().max(0.0) as u64
}

fn diagnostics_previous_log_bucket(ctx: &egui::Context) -> u64 {
    ctx.input(|input| input.time).floor().max(0.0) as u64
}

fn heartbeat_age(
    last: Option<std::time::Instant>,
    now: std::time::Instant,
) -> Option<std::time::Duration> {
    last.map(|last| now.saturating_duration_since(last))
}

/// Stable id for the About diagnostics reveal toggle in one workspace.
pub fn about_diagnostics_toggle_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-about-diagnostics-toggle", pane_id))
}

/// Stable id for the diagnostics copy action in one workspace.
pub fn diagnostics_copy_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-diagnostics-copy", pane_id))
}

/// Stable id for the previous-log copy action in one workspace.
pub fn diagnostics_previous_log_copy_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-diagnostics-previous-log-copy", pane_id))
}

/// Stable id for the previous-log path label in one workspace.
pub fn diagnostics_previous_log_path_id(pane_id: &str) -> egui::Id {
    egui::Id::unique(("made-diagnostics-previous-log-path", pane_id))
}

/// Minimal clipboard adapter so UI copy actions use the diagnostics API.
struct UiClipboard {
    ctx: egui::Context,
}

impl Clipboard for UiClipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Err(PlatformError::message(
            "clipboard read is not available from the diagnostics window",
        ))
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.ctx.copy_text(text.to_owned());
        Ok(())
    }
}

/// Give `id` the keyboard back after a click in `area`.
fn keep_focus(ui: &Ui, area: egui::Rect, id: egui::Id) {
    let clicked = ui.input(|input| {
        (input.pointer.any_pressed() || input.pointer.any_released() || input.pointer.any_down())
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| area.contains(pos))
    });
    if clicked {
        ui.ctx().memory_mut(|memory| memory.request_focus(id));
    }
}

impl Workbench {
    /// Draw the complete workspace surface.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        show_about: &mut bool,
        updates: &mut UpdatePanel,
        native_backdrop_applied: bool,
    ) {
        if !self.is_visible() {
            return;
        }
        self.record_paint();
        self.native_backdrop_applied = native_backdrop_applied;
        let layout = Layout::for_window(ui.available_width(), ui.ctx().content_rect().height());
        let margin = egui::Margin {
            left: layout.gutter as i8,
            right: layout.gutter as i8,
            top: 0,
            bottom: layout.gutter as i8,
        };
        egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
            self.workspace_ui(ui, &layout, show_about, updates, native_backdrop_applied);
        });
    }

    fn workspace_ui(
        &mut self,
        ui: &mut Ui,
        layout: &Layout,
        show_about: &mut bool,
        updates: &mut UpdatePanel,
        native_backdrop_applied: bool,
    ) {
        ui.ctx()
            .data_mut(|data| data.remove::<egui::Rect>(terminal_hit_rect_id()));
        self.sync_terminal_visibility(ui.ctx());
        self.main_panels(ui, layout, native_backdrop_applied);
        self.carry_out_chat_input(ui.ctx());
        self.apply_terminal_focus_boost(ui.ctx());
        let ctx = ui.ctx().clone();
        self.toast(&ctx, layout);
        self.about_window(&ctx, show_about, updates, layout);
    }

    pub(crate) fn sync_terminal_visibility(&mut self, ctx: &egui::Context) {
        let visible = self.is_visible() && self.terminal_on_screen();
        self.sync_browser();
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_visible(visible);
            terminal.sync_visibility(ctx, self.diag.log_mut());
        }
    }

    /// Explicitly move keyboard focus into the visible terminal after a surface
    /// or panel transition. Focus is re-applied for a few frames because the
    /// first terminal frame after a hidden preview can legitimately allocate a
    /// new auto widget id.
    pub(crate) fn request_terminal_focus(&mut self, ctx: &egui::Context) {
        if ssh_field_held(ctx) {
            return;
        }
        if self.chat_field().is_some() && self.desktop_card_open() {
            // The card over the chat takes the keyboard in its place.
            self.desktop_view.take_keyboard();
            ctx.request_repaint();
            return;
        }
        if self.focus_chat() {
            return;
        }
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(("made-terminal-focus-boost", self.pane_id())),
                4u8,
            );
        });
    }

    fn apply_terminal_focus_boost(&mut self, ctx: &egui::Context) {
        if ssh_field_held(ctx) {
            return;
        }
        let boost_id = egui::Id::unique(("made-terminal-focus-boost", self.pane_id()));
        if !self.terminal_on_screen() {
            ctx.data_mut(|data| data.remove::<u8>(boost_id));
            return;
        }
        let mut boost = ctx.data(|data| data.get_temp::<u8>(boost_id)).unwrap_or(0);
        if boost == 0 {
            return;
        }
        if self.desktop_card_open() {
            // The card over the terminal takes the keyboard in its place.
            ctx.data_mut(|data| data.remove::<u8>(boost_id));
            self.desktop_view.take_keyboard();
            ctx.request_repaint();
            return;
        }
        if let Some(focus_id) = self
            .terminal
            .as_ref()
            .and_then(|terminal| terminal.focus_id())
        {
            ctx.memory_mut(|memory| memory.request_focus(focus_id));
        }
        boost = boost.saturating_sub(1);
        ctx.data_mut(|data| data.insert_temp(boost_id, boost));
    }

    fn main_panels(&mut self, ui: &mut Ui, layout: &Layout, native_backdrop_applied: bool) {
        self.sync_local_read_roots();
        let pane_rect = ui.available_rect_before_wrap();
        let mut explorer = self.explorer.take();
        if let Some(pane) = explorer.as_mut() {
            pane.set_ui_scope(egui::Id::unique(("made-explorer", self.pane_id())));
        }
        let explorer_visible = self.explorer_visible();
        let visibility_id = egui::Id::unique(("made-explorer-visible", self.pane_id()));
        let was_explorer_visible = ui
            .ctx()
            .data(|data| data.get_temp::<bool>(visibility_id).unwrap_or(true));
        if was_explorer_visible && !explorer_visible {
            if let Some(pane) = explorer.as_ref() {
                pane.release_focus(ui.ctx());
            }
            if self.is_remote() {
                let tree_focus =
                    egui::Id::unique(("made-explorer", self.pane_id())).with("tree-focus");
                if ui.ctx().memory(|memory| memory.has_focus(tree_focus)) {
                    ui.ctx()
                        .memory_mut(|memory| memory.surrender_focus(tree_focus));
                }
            }
            if self.left_surface() == LeftSurface::Terminal {
                self.request_terminal_focus(ui.ctx());
            }
        }
        ui.ctx()
            .data_mut(|data| data.insert_temp(visibility_id, explorer_visible));
        let available = ui.available_width().max(1.0);
        let has_content = explorer.is_some() || self.workspace_error.is_some() || self.is_remote();
        let target_visible = self.explorer_visible() && has_content;
        let animation_id = egui::Id::unique(("made-explorer-animation", self.pane_id()));
        let progress = ui
            .ctx()
            .animate_bool_with_time_and_easing(
                animation_id,
                target_visible,
                0.15,
                egui::emath::easing::quadratic_out,
            )
            .clamp(0.0, 1.0);
        if has_content && (target_visible || progress > 0.0) {
            let max_width = layout.explorer_max_width(available).max(0.0);
            let width = layout
                .explorer_width(self.explorer_width(), available)
                .clamp(0.0, available);
            let panel_width = ((width + layout.pane_gap) * progress).clamp(0.0, available);
            // The panel's inner left margin is the pane gap; keep the content
            // rectangle non-negative during the first/last animation frames.
            if panel_width > layout.pane_gap + 0.5 {
                egui::Panel::right(egui::Id::unique(("made-explorer-panel", self.pane_id())))
                    .resizable(false)
                    .exact_size(panel_width)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                        left: layout.pane_gap as i8,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    }))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        let rect = ui.max_rect();
                        let splitter = egui::Rect::from_center_size(
                            egui::pos2(rect.left() - layout.pane_gap * 0.5, rect.center().y),
                            egui::vec2(theme::SPLITTER_HIT_WIDTH, rect.height()),
                        );
                        let response = ui.interact(
                            splitter,
                            explorer_splitter_id(self.pane_id()),
                            Sense::DRAG,
                        );
                        if response.dragged() {
                            let delta = ui.input(|input| input.pointer.delta().x);
                            self.set_explorer_width(
                                (width - delta).clamp(theme::EXPLORER_MIN_WIDTH, max_width),
                            );
                        }
                        if response.hovered() || response.dragged() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        }
                        let splitter_fade = ui.ctx().animate_bool_with_time_and_easing(
                            egui::Id::unique(("made-splitter-fade", self.pane_id())),
                            response.hovered() || response.dragged(),
                            theme::SPLITTER_FADE_TIME,
                            egui::emath::easing::quadratic_out,
                        );

                        // Lay the Explorer out at its full width and clip it to
                        // the animated panel. This slides the card in/out
                        // without reflowing the tree every frame.
                        let content_rect = egui::Rect::from_min_max(
                            egui::pos2(rect.left(), rect.top()),
                            egui::pos2(rect.left() + width, rect.bottom()),
                        );
                        let mut content_ui = ui.new_child(
                            UiBuilder::new()
                                .max_rect(content_rect)
                                .id_salt(("made-explorer-content", self.pane_id())),
                        );
                        content_ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                        let terminal_folder_offered = self.terminal_folder_offered();
                        let agent = self.is_agent_tab();
                        if let Some(explorer) = explorer.as_mut() {
                            explorer.set_native_backdrop_applied(native_backdrop_applied);
                            explorer.set_peek_session(agent, terminal_folder_offered);
                            explorer
                                .file_ops_mut()
                                .set_terminal_folder_offered(terminal_folder_offered);
                            explorer.tree_ui(&mut content_ui, self.diag.log_mut(), layout);
                            if let Some(folder) = explorer.file_ops_mut().take_terminal_folder() {
                                if self.set_terminal_folder(&folder) {
                                    self.request_terminal_focus(ui.ctx());
                                }
                            }
                        } else if self.is_remote() {
                            let root = self.remote_path_label().and_then(|path| {
                                made_remote::protocol::RemotePath::new(path.into_bytes()).ok()
                            });
                            let actions = if let Some(root) = root {
                                self.remote_explorer_ui(
                                    &mut content_ui,
                                    &root,
                                    layout,
                                    egui::Id::unique(("made-explorer", self.pane_id())),
                                    native_backdrop_applied,
                                )
                            } else {
                                Vec::new()
                            };
                            self.apply_remote_actions(ui.ctx(), actions);
                            if let Some(folder) = self.take_remote_terminal_folder() {
                                if self.set_terminal_folder(&folder) {
                                    self.request_terminal_focus(ui.ctx());
                                }
                            }
                        } else if let Some(error) = self.workspace_error.clone() {
                            unavailable_card(
                                &mut content_ui,
                                layout,
                                "Explorer unavailable",
                                &error.message(),
                            );
                        }

                        // Paint the capsule after the card so it cannot be
                        // covered by the sliding content.
                        if splitter_fade > 0.0 {
                            let dragged = response.dragged();
                            let opacity = theme::splitter_opacity(splitter_fade, dragged);
                            if opacity > 0.001 {
                                ui.painter().rect_filled(
                                    theme::splitter_capsule_rect(splitter.center()),
                                    CornerRadius::same(
                                        (theme::SPLITTER_CAPSULE_SIZE.x / 2.0) as u8,
                                    ),
                                    theme::splitter_capsule_color(splitter_fade, dragged),
                                );
                            }
                        }
                        response.on_hover_text("Drag to resize explorer");
                    });
            }
        }

        let opened_source_control = explorer
            .as_mut()
            .is_some_and(ExplorerPane::take_source_control_opened);
        if explorer
            .as_mut()
            .is_some_and(ExplorerPane::take_preview_opened)
        {
            self.set_left_surface(LeftSurface::Preview);
            self.sync_terminal_visibility(ui.ctx());
        }
        if self.left_surface() == LeftSurface::Preview
            && ui.ctx().memory(|memory| memory.focused().is_none())
        {
            if let Some(pane) = explorer
                .as_mut()
                .filter(|pane| pane.preview_path().is_some())
            {
                pane.focus_preview();
            } else if self.is_remote() && self.remote_has_preview() {
                self.remote_preview_focus_pending = true;
            }
        }

        let outside_prompt = self.outside_prompt_view().cloned();
        let mut outside_link = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let mut show_preview = self.left_surface() == LeftSurface::Preview;
                let turn = if show_preview {
                    self.file_turn(ui, explorer.as_ref())
                } else {
                    None
                };
                let whole = ui.available_rect_before_wrap();
                let (view, below) = above_turn_bar(whole, turn.as_ref());
                if show_preview {
                    let view = egui::UiBuilder::new().max_rect(view).id_salt("file-view");
                    let ui = &mut ui.new_child(view);
                    if let Some(pane) = explorer.as_mut() {
                        // A document link card owns the keyboard while it shows.
                        pane.set_modal_card(
                            self.document_url_card().is_some() || outside_prompt.is_some(),
                        );
                        match pane.preview_ui(ui, self.diag.log_mut(), layout) {
                            PreviewUiAction::Close => {
                                self.close_preview();
                                self.sync_terminal_visibility(ui.ctx());
                                self.request_terminal_focus(ui.ctx());
                                show_preview = false;
                            }
                            PreviewUiAction::None => {}
                        }
                        self.sync_document_card(pane.file_view_serial());
                        if let Some(url) = pane.take_web_link_request() {
                            self.offer_document_url(&url);
                        }
                        if pane.take_reveal_request() {
                            self.set_explorer_visible(true);
                        }
                        if let Some(notice) = pane.take_link_notice() {
                            self.set_notice(notice);
                        }
                        outside_link = pane.take_outside_link();
                    } else if self.is_remote() {
                        match self.remote_preview_ui(ui, layout) {
                            PreviewUiAction::Close => {
                                self.close_preview();
                                self.sync_terminal_visibility(ui.ctx());
                                self.request_terminal_focus(ui.ctx());
                                show_preview = false;
                            }
                            PreviewUiAction::None => {}
                        }
                        self.sync_document_card(self.remote_file_view_serial());
                        if self.take_remote_reveal_request() {
                            self.set_explorer_visible(true);
                        }
                    } else {
                        self.close_preview();
                        self.sync_terminal_visibility(ui.ctx());
                        show_preview = false;
                    }
                }
                let card = ui.max_rect();
                let prompt = explorer
                    .as_ref()
                    .and_then(ExplorerPane::prompt_view)
                    .or_else(|| self.remote_file_prompt_view());
                if let Some(turn) = turn.filter(|_| show_preview) {
                    let active = self.is_visible()
                        && prompt.is_none()
                        && outside_prompt.is_none()
                        && self.document_url_card().is_none();
                    self.file_turn_bar(ui, below, &turn, explorer.as_ref(), active);
                }
                if !show_preview {
                    // While a file prompt is drawn over the terminal, exclude
                    // pointer hits so clicks on the dialog/scrim never leak.
                    self.terminal_and_browser(
                        ui,
                        layout,
                        prompt.is_some() || outside_prompt.is_some(),
                    );
                }
                if let Some(prompt) = &prompt {
                    if let Some(choice) = file_prompt_ui(ui, card, layout, prompt, self.pane_id()) {
                        if let Some(pane) = explorer.as_mut() {
                            pane.answer_prompt(choice);
                            if !show_preview && pane.take_close_ready() {
                                self.close_preview();
                            } else if !show_preview && choice == crate::unsaved::Choice::Save {
                                self.set_left_surface(LeftSurface::Preview);
                            }
                        } else {
                            self.answer_remote_file_prompt(choice);
                            if !show_preview
                                && choice == crate::unsaved::Choice::Save
                                && self.file_tab_member().is_some()
                            {
                                self.set_left_surface(LeftSurface::Preview);
                            }
                        }
                    }
                }
                if show_preview {
                    if prompt.is_some() || outside_prompt.is_some() {
                        // One dialog at a time: the link card waits.
                        self.hide_document_card();
                    } else {
                        self.document_url_card_ui(ui, (card, pane_rect), layout, explorer.as_mut());
                    }
                }
            });
        // The Undo all dialog belongs to this workspace and covers all of it:
        // its scrim takes every pointer event and it owns the keyboard.
        if let Some(pane) = explorer.as_mut() {
            pane.discard_dialog_ui(ui, pane_rect, layout);
        } else if self.is_remote() {
            self.remote_discard_dialog_ui(
                ui,
                pane_rect,
                layout,
                egui::Id::unique(("made-explorer", self.pane_id())),
            );
        }
        self.explorer = explorer;
        if let Some((path, anchor)) = outside_link {
            self.open_local_named_file(path, None, anchor);
        }
        if opened_source_control {
            self.refresh_git_status_if_stale();
        }
        if let Some(prompt) = outside_prompt.as_ref() {
            if let Some(allow) = outside_prompt_ui(ui, prompt, self.pane_id()) {
                self.answer_outside_prompt(allow);
            }
        }
    }

    /// The link card of a rendered document, centered over the file view with
    /// its scrim. Unlike the terminal's card it takes keyboard focus, Dismiss
    /// first, and gives it back to the file view when it goes.
    fn document_url_card_ui(
        &mut self,
        ui: &mut Ui,
        (card_rect, pane_rect): (egui::Rect, egui::Rect),
        layout: &Layout,
        explorer: Option<&mut ExplorerPane>,
    ) {
        let Some(card) = self.document_url_card_painted(std::time::Instant::now()) else {
            return;
        };
        let pane_id = format!("{}#document", self.pane_id());
        let dialog = url_dialog_layout(ui, card_rect, layout, &card);
        self.set_document_card_reviewable(dialog.reviewable);
        // Read back: becoming reviewable restarts the arming delay.
        let card = self.document_url_card().cloned().unwrap_or(card);
        // The card holds egui focus from when it appears, or is pressed, until
        // something else takes it, with Tab and Escape routed to it instead of
        // moving focus behind it. A dialog over it takes the keyboard, and the
        // card takes it back when it appears again.
        let keys = url_card_action_id(&pane_id, "keys");
        let focused = ui.memory(|memory| memory.has_focus(keys));
        ui.interact(card_rect, keys, Sense::focusable_noninteractive());
        let covered = !ui.memory(|memory| memory.allows_interaction(ui.layer_id()));
        if covered {
            // What is over it is all that is seen: it waits again after that.
            self.hide_document_card();
        } else {
            // A press on the card's own controls does not cost it the keyboard.
            let inside = ui.rect_contains_pointer(card_rect);
            let pressed = inside && ui.input(|input| input.pointer.any_pressed());
            let dropped = inside && focused && ui.memory(|memory| memory.focused().is_none());
            // Nothing behind the card holds the keyboard from it: Tab from
            // anywhere in the pane reaches it, and Escape from the file view
            // it covers dismisses it.
            // The key itself may have moved focus already: what counts is
            // where it was.
            let last: Option<egui::Id> = ui
                .data(|data| data.get_temp(keys.with("last-focus")))
                .flatten();
            let pressed_key = |key| !focused && ui.input(|input| input.key_pressed(key));
            let tabbed = pressed_key(egui::Key::Tab) && focus_is_in(ui, last, pane_rect);
            let escaped = pressed_key(egui::Key::Escape) && focus_is_in(ui, last, card_rect);
            if tabbed {
                ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab);
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Tab);
                });
            }
            if escaped {
                ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                self.escape_document_card();
            }
            if pressed && !focused {
                // Back on the card by a press: it starts over on what opens
                // nothing.
                self.cover_document_card();
            }
            if self.take_document_card_focus() || pressed || dropped || tabbed {
                ui.memory_mut(|memory| memory.request_focus(keys));
            }
            if tabbed {
                // Shift+Tab has egui move focus in the next frame: the card
                // takes it once more then.
                ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                self.cover_document_card();
            }
        }
        let mut copied = None;
        if !covered && ui.memory(|memory| memory.has_focus(keys)) {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    keys,
                    egui::EventFilter {
                        horizontal_arrows: false,
                        vertical_arrows: false,
                        tab: true,
                        escape: true,
                    },
                );
            });
            let (back, forward, escape) = ui.input_mut(|input| {
                (
                    input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                )
            });
            let activate = crate::rendered_view::consume_activation(ui);
            if back || forward {
                self.move_document_card_focus(back);
            }
            if escape {
                self.escape_document_card();
            } else if activate {
                copied = self.activate_document_card_focus();
            }
        }
        if self.document_url_card().is_some() {
            let focus = self.document_card_focus();
            if let Some(action) =
                url_dialog_ui(ui, card_rect, &dialog, layout, &card, &pane_id, focus)
            {
                copied = self.act_on_document_card(action).or(copied);
            }
        }
        if let Some(text) = copied {
            ui.ctx().copy_text(text);
        }
        let holder = ui.memory(|memory| memory.focused());
        ui.data_mut(|data| data.insert_temp(keys.with("last-focus"), holder));
        if self.document_url_card().is_none() {
            // The card is gone: the file view card gets the keyboard back.
            ui.memory_mut(|memory| {
                if memory.has_focus(keys) {
                    memory.surrender_focus(keys);
                }
            });
            if let Some(pane) = explorer {
                pane.focus_preview();
            }
        }
    }

    /// Give the terminal its keyboard focus back after a click in `area`.
    fn keep_terminal_focus(&self, ui: &Ui, area: egui::Rect) {
        let terminal = self.terminal.as_ref();
        if let Some(id) = terminal.and_then(|terminal| terminal.focus_id()) {
            keep_focus(ui, area, id);
        }
    }

    pub(crate) fn terminal_card(&mut self, ui: &mut Ui, layout: &Layout, file_prompt_open: bool) {
        let card_rect = ui.available_rect_before_wrap();
        ui.ctx()
            .data_mut(|data| data.insert_temp(terminal_hit_rect_id(), card_rect));
        let alternate_screen = self
            .terminal
            .as_ref()
            .is_none_or(|terminal| terminal.alternate_screen());
        let terminal_fill = if self.shows_conversation() {
            theme::chat_surface(self.native_backdrop_applied)
        } else {
            theme::terminal_surface(alternate_screen)
        };
        let mut card_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(card_rect)
                .id_salt(("made-terminal-card", self.pane_id())),
        );
        let ui = &mut card_ui;
        ui.painter().rect_filled(
            card_rect,
            CornerRadius::same(layout.card_radius),
            terminal_fill,
        );
        let body_rect = card_rect;
        let mut body_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(body_rect)
                .id_salt(("made-terminal-body", self.pane_id())),
        );
        // Painting the URL dialog arms its Open from this frame. While it is
        // shown the terminal leaves pointer input over the whole body alone.
        let url_card = self.url_card_painted(std::time::Instant::now());
        let terminal_had_focus = self
            .terminal
            .as_ref()
            .is_some_and(|terminal| terminal.is_focused());
        let chat_field = self
            .chat_field()
            .filter(|field| ui.memory(|memory| memory.has_focus(*field)));
        let terminal_error = self.terminal_error.clone();
        let tab_card = self.tab_card();
        let server_card = self.server_card_shows();
        let other_content = !server_card && self.other_content_ui(&mut body_ui, body_rect);
        self.take_panel_keys(ui);
        let mut terminal = self.terminal.take();
        // A panel of artifacts may have the place of the controls too.
        let covered = self.chat_is_filled();
        let browser_button = self.browser_button_rect(card_rect).filter(|_| !covered);
        let desktop_button = self
            .desktop_button_rect(card_rect, browser_button)
            .filter(|_| !covered);
        let mode_switch = self.mode_switch_rect(card_rect).filter(|_| !covered);
        let desktop_card = desktop_button.is_some() && self.desktop_card_on_top();
        if let Some(terminal) = terminal.as_mut() {
            let covered =
                url_card.is_some() || file_prompt_open || tab_card.is_some() || desktop_card;
            terminal.set_pointer_exclusion(if covered {
                Some(body_rect)
            } else {
                let artifacts = self.artifacts_rect(ui, card_rect);
                let panel = self.panel_over_terminal();
                let controls = [
                    browser_button,
                    desktop_button,
                    mode_switch,
                    artifacts,
                    panel,
                ];
                controls.into_iter().flatten().reduce(egui::Rect::union)
            });
        }
        let mut output = TerminalUiOutput::default();
        if server_card {
            remote_open_card(&mut body_ui, layout, self);
        } else if other_content {
            // The conversation, or the terminal that ended, is there already.
        } else if let Some(terminal) = terminal.as_mut() {
            let produced = terminal.ui(
                &mut body_ui,
                &self.platform,
                &mut self.metrics,
                self.diag.log_mut(),
            );
            output.restart_requested = produced.restart_requested;
            output.input_sent = produced.input_sent;
            output.notice = produced.notice;
            output.focus_exit_requested = produced.focus_exit_requested;
            output.link_activated = produced.link_activated;
        } else if self.is_remote() {
            let detail = self.remote_detail().unwrap_or(
                "Remote terminal input is paused until SSH attaches. No local shell was started.",
            );
            if self.remote_connecting() {
                terminal_connecting_card(&mut body_ui, detail);
            } else {
                terminal_unavailable_card(&mut body_ui, layout, detail, false);
            }
        } else {
            terminal_unavailable_card(
                &mut body_ui,
                layout,
                terminal_error
                    .as_deref()
                    .unwrap_or("The terminal could not be started."),
                true,
            );
        }
        self.terminal = terminal;

        self.switch_motion_ui(ui, body_rect, layout.card_radius);
        if !other_content {
            self.panel_over_terminal_ui(ui, body_rect);
        }
        if !covered {
            self.artifacts_button_ui(ui, card_rect);
        }
        if let Some(rect) = mode_switch {
            self.mode_switch_ui(ui, rect);
        }
        // Under the questions of the tab, as the other controls are.
        if let Some(rect) = desktop_button {
            self.desktop_button_ui(ui, rect);
            if terminal_had_focus {
                self.keep_terminal_focus(ui, rect);
            }
            if let Some(field) = chat_field {
                keep_focus(ui, rect, field);
            }
        }
        if let Some(rect) = browser_button {
            self.browser_button_ui(ui, rect);
        }
        // One question at a time: the link waits, and the desktop's card goes
        // before what the tab only tells.
        if desktop_card {
            self.forget_tab_card(ui);
        } else if url_card.is_none() && !file_prompt_open {
            self.tab_card_ui(ui, body_rect, layout);
        }
        if desktop_button.is_some() {
            if url_card.is_none() && !self.tab_asks() {
                self.desktop_card_ui(ui, body_rect, layout);
            }
        } else {
            // A card goes with its control.
            self.desktop_view = Default::default();
        }

        // Drawn over the terminal body after it, so it is on top: showing or
        // hiding it never changes the terminal grid, so the child gets no
        // resize.
        if let Some(card) = url_card {
            let dialog = url_dialog_layout(ui, body_rect, layout, &card);
            self.set_url_card_reviewable(dialog.reviewable);
            // Read back: becoming reviewable restarts the arming delay.
            let card = self.url_card().cloned().unwrap_or(card);
            if let Some(action) =
                url_dialog_ui(ui, body_rect, &dialog, layout, &card, self.pane_id(), None)
            {
                if let Some(text) = self.act_on_url_card(action) {
                    ui.ctx().copy_text(text);
                }
            }
            // A click on the dialog or its scrim must not cost the terminal
            // its keyboard focus: the dialog's controls take it only for the
            // click, and typing keeps going to the terminal.
            if terminal_had_focus {
                self.keep_terminal_focus(ui, body_rect);
            }
        }

        if output.focus_exit_requested {
            let target = ui
                .ctx()
                .data(|data| {
                    data.get_temp::<egui::Id>(egui::Id::unique((
                        "made-terminal-exit-target",
                        self.pane_id(),
                    )))
                })
                .unwrap_or_else(|| top_action_id("open-folder"));
            if let Some(terminal_id) = self
                .terminal
                .as_ref()
                .and_then(|terminal| terminal.focus_id())
            {
                ui.ctx().data_mut(|data| {
                    data.remove::<u8>(egui::Id::unique((
                        "made-terminal-focus-boost",
                        self.pane_id(),
                    )));
                });
                ui.ctx().memory_mut(|memory| {
                    memory.surrender_focus(terminal_id);
                    memory.request_focus(target);
                });
            }
        }

        ui.painter().rect_stroke(
            card_rect,
            CornerRadius::same(layout.card_radius),
            Stroke::new(1.0, theme::BORDER),
            StrokeKind::Inside,
        );

        if output.input_sent {
            self.last_activity = std::time::Instant::now();
        }
        if let Some(notice) = output.notice {
            self.set_notice(notice);
        }
        if let Some(url) = output.link_activated {
            self.offer_terminal_link(&url);
        }
        if output.restart_requested {
            self.restart_terminal();
        }
    }

    /// The exit banner's action: relaunch the exited local child. A remote
    /// pane has no local child to relaunch, and nothing ever runs on this
    /// host in its place: its action opens a shell on the server, or
    /// reconnects a lost session.
    pub(crate) fn restart_terminal(&mut self) {
        if self.is_remote() {
            // While the SSH transport is connected the banner offers `Open
            // shell`; once it is lost, Reconnect. Neither starts a program
            // here or replays input.
            if !self.open_remote_shell() && !self.reconnect_remote() {
                self.set_notice("The SSH session is not available to open a shell.");
            }
            return;
        }
        let folder = match self.resume_folder().transpose() {
            Ok(folder) => folder,
            Err(detail) => {
                self.diag
                    .log_mut()
                    .record(crate::diagnostics::LogLevel::Error, detail.clone());
                self.set_notice(detail);
                return;
            }
        };
        if let Some(terminal) = self.terminal.as_mut() {
            if let Some(folder) = folder {
                terminal.set_launch_folder(folder);
            }
            let label = self.terminal_target.program_label();
            // Those of a switch hold for the launch that followed it only.
            terminal.drop_last_arguments(self.modes.take_switch_arguments());
            match terminal.relaunch(&self.platform, self.diag.log_mut()) {
                Ok(()) => {
                    self.modes.note_launch();
                    self.set_notice(format!("{label} restarted."));
                }
                Err(error) => {
                    self.diag.log_mut().record(
                        crate::diagnostics::LogLevel::Error,
                        format!(
                            "{} relaunch failed: {error}",
                            self.terminal_target.log_label()
                        ),
                    );
                    self.set_notice(format!("{label} relaunch failed: {error}"));
                }
            }
        }
    }

    fn toast(&mut self, ctx: &egui::Context, layout: &Layout) {
        let Some(notice) = self.notice().map(str::to_owned) else {
            return;
        };
        // Drawn on its own layer with a measured rectangle rather than as an
        // `egui::Area`, whose first appearance asks for follow-up frames to
        // settle its size and order: the toast must cost one frame to show.
        let id = egui::Id::unique(("made-toast", self.pane_id()));
        let layer = egui::LayerId::new(egui::Order::Foreground, id);
        let max_width = if layout.compact { 300.0 } else { 360.0 };
        let margin = egui::vec2(10.0, 8.0);
        let galley = ctx.layer_painter(layer).layout(
            sanitize_display(&notice, 240),
            FontId::proportional(11.0),
            theme::TEXT_SECONDARY,
            max_width - 2.0 * margin.x,
        );
        let size = galley.size() + 2.0 * margin;
        let corner = CornerRadius::same(8);
        let rect = egui::Rect::from_min_size(
            ctx.content_rect().right_bottom()
                + egui::vec2(-layout.gutter, layout.toast_bottom_offset())
                - size,
            size,
        );
        // Only painted: a widget on this layer would take the clicks and
        // drags meant for what lies under the toast.
        let painter = ctx.layer_painter(layer);
        painter.add(theme::SHADOW_TOAST.as_shape(rect, corner));
        painter.rect(
            rect,
            corner,
            theme::BG_ELEVATED,
            Stroke::new(1.0, theme::BORDER_CONTROL),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + margin, galley, theme::TEXT_SECONDARY);
    }

    fn diagnostics_signature(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.pane_id().hash(&mut hasher);
        self.diag.log().revision().hash(&mut hasher);
        self.integration.status().label().hash(&mut hasher);
        self.integration.reason().code.code().hash(&mut hasher);
        self.integration.reason().detail.hash(&mut hasher);
        self.focus_unavailable.hash(&mut hasher);
        self.integration
            .connection()
            .map(|connection| connection.connection_id)
            .hash(&mut hasher);
        self.integration.last_revision().hash(&mut hasher);
        self.integration.active_session_id().hash(&mut hasher);
        self.integration.active_session_title().hash(&mut hasher);
        self.shell_cwd().hash(&mut hasher);
        self.root_source().hash(&mut hasher);
        if let Some(view) = self
            .follow
            .as_ref()
            .and_then(|follow| follow.view_directory())
        {
            view.directory().hash(&mut hasher);
            view.available.hash(&mut hasher);
            view.reason.hash(&mut hasher);
        }
        self.explorer_root().hash(&mut hasher);
        self.session_root().hash(&mut hasher);
        self.peek_root().hash(&mut hasher);
        if let Some(worktree) = self.worktree() {
            worktree.status.label().hash(&mut hasher);
            worktree.branch.hash(&mut hasher);
            worktree.worktree_label.hash(&mut hasher);
            worktree.is_linked_worktree.hash(&mut hasher);
        }
        self.session_map.len().hash(&mut hasher);
        self.session_map.active_session_id().hash(&mut hasher);
        if let Some(bridge) = self.bridge() {
            bridge.current_connection_id().hash(&mut hasher);
            bridge.dropped_events().hash(&mut hasher);
            bridge.coalesced_states().hash(&mut hasher);
        }
        if let Some(explorer) = self.explorer.as_ref() {
            explorer.has_watcher().hash(&mut hasher);
            explorer.watcher_loading().hash(&mut hasher);
            explorer.watcher_error().hash(&mut hasher);
        }
        for (key, report) in self.row_reports() {
            key.hash(&mut hasher);
            report.pill.label().hash(&mut hasher);
            report.sentence.hash(&mut hasher);
        }
        // BEGIN remote-path (AIA-02)
        if let Some(report) = self.remote_opencode_diagnostics() {
            report.status.label().hash(&mut hasher);
            report.code.hash(&mut hasher);
            report.reason.hash(&mut hasher);
        }
        // END remote-path
        hasher.finish()
    }

    fn diagnostics_cache(&self, ctx: &egui::Context) -> Arc<DiagnosticsUiCache> {
        let signature = self.diagnostics_signature();
        let id = diagnostics_cache_id(self.pane_id());
        if let Some(cache) = ctx.data(|data| data.get_temp::<Arc<DiagnosticsUiCache>>(id)) {
            if cache.signature == signature {
                return cache;
            }
        }
        // `diagnostics_snapshot` already attaches the selected workspace
        // context through `workspace_diagnostics_context`.
        let snapshot = self.diagnostics_snapshot();
        let bridge_stats = self
            .bridge()
            .map(|bridge| {
                format!(
                    "connection={:?} dropped={} coalesced={}",
                    bridge.current_connection_id(),
                    bridge.dropped_events(),
                    bridge.coalesced_states()
                )
            })
            .unwrap_or_else(|| "bridge unavailable".to_owned());
        let log_path = self.sanitized_log_path();
        let copy = sanitize_copy_text(&snapshot.to_text(), self.token(), 1024 * 1024);
        let cache = Arc::new(DiagnosticsUiCache {
            signature,
            snapshot,
            bridge_stats,
            log_path,
            copy,
        });
        ctx.data_mut(|data| data.insert_temp(id, cache.clone()));
        cache
    }

    /// Previous-log existence, statting at most once per second while open.
    fn diagnostics_previous_log_exists(&self, ctx: &egui::Context) -> bool {
        let bucket = diagnostics_previous_log_bucket(ctx);
        let id = egui::Id::unique(("made-diagnostics-previous-log-exists", self.pane_id()));
        if let Some((cached_bucket, exists)) = ctx.data(|data| data.get_temp::<(u64, bool)>(id)) {
            if cached_bucket == bucket {
                return exists;
            }
        }
        let exists = self.diag.previous_log_exists();
        ctx.data_mut(|data| data.insert_temp(id, (bucket, exists)));
        exists
    }

    fn diagnostics_metrics_cache(&self, ctx: &egui::Context) -> Arc<DiagnosticsMetricsCache> {
        let bucket = diagnostics_metrics_bucket(ctx);
        let id = diagnostics_metrics_cache_id(self.pane_id());
        if let Some(cache) = ctx.data(|data| data.get_temp::<Arc<DiagnosticsMetricsCache>>(id)) {
            if cache.bucket == bucket {
                return cache;
            }
        }
        let cache = Arc::new(DiagnosticsMetricsCache {
            bucket,
            text: self.metrics.report().to_text(),
        });
        ctx.data_mut(|data| data.insert_temp(id, cache.clone()));
        cache
    }

    fn about_window(
        &mut self,
        ctx: &egui::Context,
        show_about: &mut bool,
        updates: &mut UpdatePanel,
        layout: &Layout,
    ) {
        if !*show_about {
            if ctx.data(|data| data.get_temp::<bool>(about_open_id()).unwrap_or(false)) {
                ctx.data_mut(|data| data.insert_temp(about_open_id(), false));
            }
            return;
        }
        let was_open = ctx.data(|data| data.get_temp::<bool>(about_open_id()).unwrap_or(false));
        if !was_open {
            self.about_diagnostics_visible = false;
            self.about_open_generation = self.about_open_generation.wrapping_add(1);
            ctx.data_mut(|data| {
                data.remove::<Arc<DiagnosticsUiCache>>(diagnostics_cache_id(self.pane_id()));
                data.insert_temp(
                    about_browser_id(),
                    AboutBrowserUi {
                        browser: crate::browser::about(self.paths.as_ref()),
                        ..AboutBrowserUi::default()
                    },
                );
            });
        }
        let mut browser = ctx
            .data(|data| data.get_temp::<AboutBrowserUi>(about_browser_id()))
            .unwrap_or_default();
        let mut browser_action = None;
        let cache = self.diagnostics_cache(ctx);
        let previous_log_exists = self.diagnostics_previous_log_exists(ctx);
        let metrics_cache = self.diagnostics_metrics_cache(ctx);
        let snapshot = &cache.snapshot;
        let performance = metrics_cache.text.as_str();
        let bridge_stats = cache.bridge_stats.as_str();
        let heartbeat_age =
            heartbeat_age(self.integration.last_heartbeat(), std::time::Instant::now());
        let config_failure = self.config_failure.clone();
        let log_write_issue = self.log_write_issue.clone();
        let log_path = cache.log_path.as_str();
        let pane_id = self.pane_id().to_owned();
        let about = workbench_about(self, snapshot);
        let reason_full = about.headline.sentence.to_owned();
        let reason = sanitize_display(&reason_full, 320);
        let owner = crate::integrations::session_channel_label(self.integrations());
        let content = ctx.content_rect();
        let width = (content.width() - 64.0).clamp(440.0, 680.0);
        let mut open = *show_about;
        let mut copy_requested = false;
        let mut previous_copy_requested = false;
        let mut detail_visible = self.about_diagnostics_visible;
        // The compact card fits the Updates section and its confirmation.
        let browser_height = browser.height();
        let collapsed_height = 220.0 + updates_section_height(updates) + browser_height;
        // The expanded card leaves the title-bar band and egui's 5px pointer
        // margin around the window clear, so the wordmark that closes About
        // and the caption buttons stay reachable.
        let expanded_height =
            (content.height() - 2.0 * (layout.content_top() + ABOUT_BAND_CLEARANCE)).max(360.0);
        let reveal_id = egui::Id::unique((
            "made-about-diagnostics-reveal",
            self.pane_id(),
            self.about_open_generation,
        ));
        let reveal = ctx.animate_bool_with_time_and_easing(
            reveal_id,
            self.about_diagnostics_visible,
            ABOUT_REVEAL_TIME,
            egui::emath::easing::quadratic_out,
        );
        let window_height = collapsed_height + (expanded_height - collapsed_height) * reveal;

        egui::Window::new("About")
            .id(egui::Id::unique(("made-about-window", self.pane_id())))
            .open(&mut open)
            .resizable(false)
            .movable(false)
            .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .fixed_size(egui::vec2(width, window_height))
            .collapsible(false)
            .frame(theme::floating_frame())
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    theme::wordmark_brand(ui);
                    ui.label(theme::mono(
                        format!("{APP_NAME} {APP_VERSION}"),
                        10.5,
                        theme::TEXT_TERTIARY,
                    ));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let label = if detail_visible {
                            "Hide diagnostics"
                        } else {
                            "Show diagnostics"
                        };
                        let toggle = if detail_visible {
                            theme::primary_action(
                                ui,
                                about_diagnostics_toggle_id(&pane_id),
                                label,
                                layout.button_height,
                                true,
                                theme::BG_CARD,
                            )
                        } else {
                            theme::secondary_action(
                                ui,
                                about_diagnostics_toggle_id(&pane_id),
                                label,
                                layout.button_height,
                                true,
                                theme::BG_CARD,
                            )
                        };
                        toggle.response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
                        });
                        if toggle.activated {
                            detail_visible = !detail_visible;
                        }
                    });
                });
                ui.label(theme::body("Minimal Agentic Development Environment"));
                ui.label(theme::micro(APP_DESCRIPTION));
                ui.add_space(6.0);
                updates_section(ui, updates, layout);
                browser_action = browser_section(ui, &mut browser, layout);
                ui.add_space(6.0);
                if reveal <= 0.001 {
                    let remaining = ui.available_height().max(0.0);
                    ui.add_space(remaining);
                    return;
                }
                ui.multiply_opacity(reveal);
                ui.separator();
                ui.horizontal(|ui| {
                    about_pill_ui(ui, &about.headline, layout);
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let copy_action = theme::secondary_action(
                            ui,
                            diagnostics_copy_id(self.pane_id()),
                            "Copy diagnostics",
                            layout.button_height,
                            true,
                            theme::BG_CARD,
                        );
                        copy_action
                            .response
                            .on_hover_text("Copy the redacted diagnostics report");
                        if copy_action.activated {
                            copy_requested = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            cut_label(ui, theme::micro(&reason), &reason_full);
                        });
                    });
                });
                // Compact cards scroll the rows with the detail so the log
                // footer stays inside the window.
                if !layout.compact {
                    about_rows_ui(ui, &about, layout);
                }
                if let Some(failure) = &config_failure {
                    notice_strip(
                        ui,
                        layout,
                        theme::WARNING_TINT,
                        theme::WARNING,
                        &format!("configuration: {}", sanitize_display(failure, 400)),
                        &sanitize_display(failure, 700),
                        None,
                    );
                }
                if let Some(issue) = &log_write_issue {
                    let (fill, tone) = log_issue_tone(issue.severity);
                    let message = crate::diagnostics::redact_hex_secrets(&sanitize_display(
                        &issue.message,
                        700,
                    ));
                    notice_strip(
                        ui,
                        layout,
                        fill,
                        tone,
                        &format!("log: {}", sanitize_display(&message, 400)),
                        &message,
                        None,
                    );
                }

                let detail_height = (ui.available_height() - 90.0).max(48.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(detail_height)
                    .show(ui, |ui| {
                        if layout.compact {
                            about_rows_ui(ui, &about, layout);
                        }
                        diagnostics_section(ui, "WORKSPACE");
                        diagnostics_rows(
                            ui,
                            "made-diag-workspace",
                            &[
                                (
                                    "Identity",
                                    snapshot
                                        .workspace_identity
                                        .clone()
                                        .unwrap_or_else(|| "unavailable".to_owned()),
                                ),
                                (
                                    "Label",
                                    snapshot
                                        .workspace_label
                                        .clone()
                                        .unwrap_or_else(|| "unavailable".to_owned()),
                                ),
                                (
                                    "Path",
                                    snapshot
                                        .workspace_path
                                        .as_ref()
                                        .map(|path| path.display().to_string())
                                        .unwrap_or_else(|| "unavailable".to_owned()),
                                ),
                                (
                                    "Shell cwd",
                                    snapshot
                                        .shell_cwd
                                        .as_ref()
                                        .map(|path| path.display().to_string())
                                        .unwrap_or_else(|| "unknown".to_owned()),
                                ),
                                ("Cwd reporting", cwd_reporting_text(snapshot)),
                                (
                                    "Effective root",
                                    snapshot
                                        .active_root
                                        .as_ref()
                                        .map(|path| path.display().to_string())
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                                (
                                    "Root source",
                                    snapshot
                                        .root_source
                                        .clone()
                                        .unwrap_or_else(|| "unknown".to_owned()),
                                ),
                                (
                                    "View directory",
                                    match (
                                        &snapshot.view_directory,
                                        snapshot.view_directory_available,
                                    ) {
                                        (Some(path), Some(false)) => format!(
                                            "{} (unavailable{})",
                                            path.display(),
                                            snapshot
                                                .view_directory_reason
                                                .as_ref()
                                                .map(|reason| format!(": {reason}"))
                                                .unwrap_or_default()
                                        ),
                                        (Some(path), _) => path.display().to_string(),
                                        (None, _) => "none".to_owned(),
                                    },
                                ),
                                (
                                    "Watcher",
                                    snapshot
                                        .watcher
                                        .clone()
                                        .unwrap_or_else(|| "unavailable".to_owned()),
                                ),
                            ],
                        );

                        diagnostics_section(ui, &owner_section(owner, "CONNECTION"));
                        diagnostics_rows(
                            ui,
                            "made-diag-connection",
                            &[
                                ("Reason code", snapshot.reason_code.to_owned()),
                                ("Bridge", bridge_stats.to_owned()),
                                (
                                    "Protocol",
                                    snapshot
                                        .protocol_version
                                        .map(|version| version.to_string())
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                                (
                                    "Last revision",
                                    snapshot
                                        .last_revision
                                        .map(|revision| revision.to_string())
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                                (
                                    "Heartbeat/state age",
                                    heartbeat_age
                                        .map(|age| format!("{:.3}s", age.as_secs_f64()))
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                                (
                                    "Tabs enabled",
                                    if snapshot.tabs_enabled { "yes" } else { "no" }.to_owned(),
                                ),
                                (
                                    "Token fingerprint",
                                    snapshot
                                        .token_fingerprint
                                        .clone()
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                            ],
                        );

                        diagnostics_section(ui, &owner_section(owner, "SESSION"));
                        let mut session_rows = vec![
                            (
                                "Active session",
                                snapshot
                                    .active_session_id
                                    .clone()
                                    .unwrap_or_else(|| "none".to_owned()),
                            ),
                            (
                                "Active title",
                                snapshot
                                    .active_session_title
                                    .clone()
                                    .unwrap_or_else(|| "none".to_owned()),
                            ),
                        ];
                        if let Some(subpath) = &snapshot.active_subpath {
                            session_rows.push(("Subpath", subpath.clone()));
                        }
                        session_rows.push((
                            "Active root",
                            snapshot
                                .active_root
                                .as_ref()
                                .map(|root| root.display().to_string())
                                .unwrap_or_else(|| "none".to_owned()),
                        ));
                        diagnostics_rows(ui, "made-diag-session", &session_rows);

                        diagnostics_section(ui, "WORKTREE");
                        let mut worktree_rows = vec![(
                            "Status",
                            snapshot
                                .worktree_status
                                .map(|status| status.label().to_owned())
                                .unwrap_or_else(|| "none".to_owned()),
                        )];
                        if let Some(branch) = &snapshot.worktree_branch {
                            worktree_rows.push(("Branch", branch.clone()));
                        }
                        if let Some(label) = &snapshot.worktree_label {
                            worktree_rows.push(("Label", label.clone()));
                        }
                        if snapshot.worktree_is_linked {
                            worktree_rows.push(("Worktree kind", "linked worktree".to_owned()));
                        }
                        if let Some(reason) = &snapshot.worktree_reason {
                            worktree_rows.push(("Reason", reason.clone()));
                        }
                        if let Some(viewed) = &snapshot.viewed_worktree {
                            worktree_rows.push(("Viewed worktree", viewed.display().to_string()));
                        }
                        diagnostics_rows(ui, "made-diag-worktree", &worktree_rows);

                        diagnostics_section(ui, "VERSIONS");
                        let owner_plugin = owner
                            .map_or_else(|| "Plugin".to_owned(), |owner| format!("{owner} plugin"));
                        diagnostics_rows(
                            ui,
                            "made-diag-versions",
                            &[
                                (
                                    owner_plugin.as_str(),
                                    snapshot
                                        .plugin_version
                                        .clone()
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                                (
                                    "OpenCode",
                                    snapshot
                                        .opencode_version
                                        .clone()
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                                ("Made", snapshot.app_version.clone()),
                                (
                                    "Last command-line apply",
                                    snapshot
                                        .update_apply
                                        .clone()
                                        .unwrap_or_else(|| "none".to_owned()),
                                ),
                            ],
                        );

                        diagnostics_section(ui, "METRICS");
                        egui::Frame::new()
                            .fill(theme::BG_DEEP)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.label(theme::mono(performance, 10.5, theme::TEXT_SECONDARY));
                            });

                        diagnostics_section(ui, "LOG");
                        egui::Frame::new()
                            .fill(theme::BG_DEEP)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("made-diagnostics-log")
                                    .max_height(160.0)
                                    .show(ui, |ui| {
                                        for entry in &snapshot.entries {
                                            let (tone, _) = log_level_tone(entry.level);
                                            let message = sanitize_display(
                                                &format!(
                                                    "{}{}{}",
                                                    entry.message,
                                                    entry
                                                        .reason
                                                        .as_ref()
                                                        .map(|reason| format!(" reason={reason}"))
                                                        .unwrap_or_default(),
                                                    entry
                                                        .session_id
                                                        .as_ref()
                                                        .map(|session| format!(
                                                            " session={session}"
                                                        ))
                                                        .unwrap_or_default(),
                                                ),
                                                2000,
                                            );
                                            let mut job = egui::text::LayoutJob::default();
                                            job.append(
                                                &format!("#{} ", entry.sequence),
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: FontId::monospace(10.0),
                                                    color: theme::TEXT_TERTIARY,
                                                    ..Default::default()
                                                },
                                            );
                                            job.append(
                                                &format!("[{}] ", entry.level.label()),
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: FontId::monospace(10.0),
                                                    color: tone,
                                                    ..Default::default()
                                                },
                                            );
                                            job.append(
                                                &message,
                                                0.0,
                                                egui::TextFormat {
                                                    font_id: FontId::monospace(10.5),
                                                    color: theme::TEXT_SECONDARY,
                                                    ..Default::default()
                                                },
                                            );
                                            ui.add(egui::Label::new(job).selectable(false));
                                        }
                                    });
                            });
                    });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(theme::mono("Previous log", 10.0, theme::TEXT_TERTIARY));
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let exists = previous_log_exists;
                        let action = theme::quiet_secondary_action(
                            ui,
                            diagnostics_previous_log_copy_id(&pane_id),
                            "Copy previous log path",
                            layout.button_height,
                            exists,
                            theme::BG_DEEP,
                        );
                        action.response.on_hover_text("Copy the previous log path");
                        if action.activated && snapshot.previous_log_location.is_some() {
                            previous_copy_requested = true;
                        }
                        let path = snapshot
                            .previous_log_location
                            .as_deref()
                            .unwrap_or("unavailable");
                        let response = ui.add(
                            egui::Label::new(theme::mono(
                                sanitize_display(path, 512),
                                10.0,
                                theme::TEXT_TERTIARY,
                            ))
                            .truncate(),
                        );
                        ui.interact(
                            response.rect,
                            diagnostics_previous_log_path_id(&pane_id),
                            Sense::hover(),
                        )
                        .on_hover_text(sanitize_display(path, 2048));
                    });
                });
                if !previous_log_exists {
                    ui.label(theme::mono("not yet rotated", 10.0, theme::TEXT_TERTIARY));
                }

                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if theme::ghost_button(ui, "Copy log path", false, layout.button_height)
                            .clicked()
                        {
                            ctx.copy_text(log_path.to_owned());
                        }
                        ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                            let text = theme::mono(log_path, 10.0, theme::TEXT_TERTIARY);
                            cut_label(ui, text, log_path);
                        });
                    });
                });
                let remaining = ui.available_height().max(0.0);
                ui.add_space(remaining);
            });

        if !open && updates.confirming {
            updates.actions.push(UpdateAction::Dismiss);
        }
        *show_about = open;
        self.about_diagnostics_visible = detail_visible;
        if previous_copy_requested {
            let mut clipboard = UiClipboard { ctx: ctx.clone() };
            if let Err(error) = self.diag.copy_previous_log_path(&mut clipboard) {
                eprintln!("made: could not copy previous log path: {error}");
            }
        }
        if copy_requested {
            ctx.data_mut(|data| {
                data.remove::<Arc<DiagnosticsUiCache>>(diagnostics_cache_id(self.pane_id()));
            });
            let fresh = self.diagnostics_cache(ctx);
            ctx.copy_text(fresh.copy.clone());
        }
        if let Some((action, paths)) = browser_action.zip(self.paths.as_ref()) {
            let done = match action {
                BrowserAction::AskAgain => crate::browser::ask_again(paths),
                BrowserAction::Uninstall => crate::browser::uninstall(paths),
            };
            browser.error = done.err();
            browser.browser = crate::browser::about(Some(paths));
        }
        ctx.data_mut(|data| data.insert_temp(about_browser_id(), browser));
        ctx.data_mut(|data| data.insert_temp(about_open_id(), open));
    }
}

/// Stable id of About's `Check for updates` button.
pub fn about_update_check_id() -> egui::Id {
    egui::Id::unique("made-about-update-check")
}

/// Stable id of About's `Check for updates automatically` toggle.
pub fn about_update_automatic_id() -> egui::Id {
    egui::Id::unique("made-about-update-automatic")
}

/// Stable id of About's `Restart to update` button.
pub fn about_update_restart_id() -> egui::Id {
    egui::Id::unique("made-about-update-restart")
}

/// Stable id of the inline confirmation's `Restart now` button.
pub fn about_update_restart_now_id() -> egui::Id {
    egui::Id::unique("made-about-update-restart-now")
}

/// Stable id of the inline confirmation's `Not now` button.
pub fn about_update_not_now_id() -> egui::Id {
    egui::Id::unique("made-about-update-not-now")
}

/// Wording of the inline restart confirmation.
pub fn restart_confirmation_text(version: &str) -> String {
    format!(
        "Restart into Made {version}? Every open workspace and terminal, including running \
         programs and SSH sessions, will close and will not be restored."
    )
}

fn updates_section_height(updates: &UpdatePanel) -> f32 {
    let mut height = 24.0;
    if updates.controls {
        height += 34.0;
    }
    if updates.confirming {
        height += 74.0;
    }
    height
}

/// The About Updates section: one status line, and for an installed build
/// the check button, the automatic-check toggle, the restart action and its
/// inline confirmation. A non-installed build shows only its status line.
fn updates_section(ui: &mut Ui, updates: &mut UpdatePanel, layout: &Layout) {
    ui.horizontal(|ui| {
        ui.label(theme::mono("UPDATES", 10.0, theme::TEXT_TERTIARY));
        let status = updates.notice.as_deref().unwrap_or(&updates.status_line);
        cut_label(ui, theme::micro(status), status);
    });
    if !updates.controls {
        return;
    }
    ui.horizontal(|ui| {
        let check = theme::secondary_action(
            ui,
            about_update_check_id(),
            "Check for updates",
            layout.button_height,
            !updates.busy,
            theme::BG_CARD,
        );
        check.response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, !updates.busy, "Check for updates")
        });
        if check.activated && !updates.busy {
            updates.actions.push(UpdateAction::CheckNow);
        }
        let toggle = theme::toggle_action(
            ui,
            about_update_automatic_id(),
            "Check for updates automatically",
            updates.automatic,
            layout.button_height,
            theme::BG_CARD,
        );
        if toggle.activated {
            updates
                .actions
                .push(UpdateAction::SetAutomatic(!updates.automatic));
        }
        if updates.ready.is_some() && !updates.confirming {
            let restart = theme::primary_action(
                ui,
                about_update_restart_id(),
                "Restart to update",
                layout.button_height,
                true,
                theme::BG_CARD,
            );
            restart.response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Restart to update")
            });
            if restart.activated {
                updates.actions.push(UpdateAction::RequestRestart);
            }
        }
    });
    if let (true, Some(version)) = (updates.confirming, updates.ready.clone()) {
        egui::Frame::NONE
            .fill(theme::BG_ELEVATED)
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.label(theme::micro(restart_confirmation_text(&version)));
                ui.horizontal(|ui| {
                    let now = theme::primary_action(
                        ui,
                        about_update_restart_now_id(),
                        "Restart now",
                        layout.button_height,
                        true,
                        theme::BG_ELEVATED,
                    );
                    now.response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, "Restart now")
                    });
                    if now.activated {
                        updates.actions.push(UpdateAction::RestartNow);
                    }
                    let later = theme::secondary_action(
                        ui,
                        about_update_not_now_id(),
                        "Not now",
                        layout.button_height,
                        true,
                        theme::BG_ELEVATED,
                    );
                    later.response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, "Not now")
                    });
                    if later.activated {
                        updates.actions.push(UpdateAction::Dismiss);
                    }
                });
            });
    }
}

fn cwd_reporting_text(snapshot: &crate::diagnostics::DiagnosticsSnapshot) -> String {
    let state = match snapshot.cwd_supported {
        Some(true) => "supported",
        Some(false) => "unsupported",
        None => "unknown",
    };
    match &snapshot.cwd_reason {
        Some(reason) => format!("{state} — {reason}"),
        None => state.to_owned(),
    }
}

/// Stable id of a control of a workspace's unsaved-changes dialog: `save`,
/// `dont-save`, `cancel`, or the `scrim` behind it.
pub fn file_prompt_action_id(pane_id: &str, action: &str) -> egui::Id {
    egui::Id::unique(("made-file-prompt", pane_id, action))
}

/// What the unsaved-changes dialog says about the action it asks about.
fn file_prompt_reason(intent: &Intent) -> &'static str {
    match intent {
        Intent::Close => "before closing it",
        Intent::OpenFile(_) | Intent::OpenDiff(_) => "before opening another file",
        Intent::OpenImage(_) => "before opening an image",
        Intent::Refresh => "before reloading it from disk",
        Intent::CloseTab => "before closing this workspace",
    }
}

/// The unsaved-changes dialog over a workspace's file view: a scrim that takes
/// every pointer event, the question, and Save, Don't Save and Cancel. Save has
/// keyboard focus when it opens, Tab moves between the three and Escape is
/// Cancel.
fn file_prompt_ui(
    ui: &mut Ui,
    body: egui::Rect,
    layout: &Layout,
    prompt: &PromptView,
    pane_id: &str,
) -> Option<Choice> {
    let ids = [
        ("save", file_prompt_action_id(pane_id, "save")),
        ("dont-save", file_prompt_action_id(pane_id, "dont-save")),
        ("cancel", file_prompt_action_id(pane_id, "cancel")),
    ];
    ui.interact(
        body,
        file_prompt_action_id(pane_id, "scrim"),
        Sense::click_and_drag(),
    );
    ui.painter().rect_filled(
        body,
        CornerRadius::same(layout.card_radius),
        URL_DIALOG_SCRIM,
    );
    let width = (body.width() - 2.0 * URL_DIALOG_MARGIN).clamp(120.0, 420.0);
    let height = 118.0_f32.min(body.height());
    let rect = egui::Rect::from_center_size(body.center(), egui::vec2(width, height));
    ui.interact(
        rect,
        file_prompt_action_id(pane_id, "card"),
        Sense::click_and_drag(),
    );
    let radius = CornerRadius::same(URL_DIALOG_RADIUS);
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(body));
    painter.add(theme::SHADOW_FLOAT.as_shape(rect, radius));
    painter.rect(
        rect,
        radius,
        theme::BG_CARD,
        Stroke::new(1.0, theme::BORDER),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(URL_DIALOG_PADDING);
    let mut content = ui.new_child(
        UiBuilder::new()
            .id_salt(("made-file-prompt", pane_id))
            .max_rect(inner)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    content.set_clip_rect(rect.intersect(body));
    content.spacing_mut().item_spacing = egui::vec2(layout.gap, layout.gap);
    let title = format!("Save changes to {}?", truncate_end(&prompt.file_name, 40));
    content.add(
        egui::Label::new(
            RichText::new(title)
                .font(FontId::proportional(13.0))
                .color(theme::TEXT_PRIMARY),
        )
        .truncate(),
    );
    content.add(
        egui::Label::new(theme::micro(format!(
            "Your changes will be lost if you don't save them {}.",
            file_prompt_reason(&prompt.intent)
        )))
        .wrap(),
    );

    let ctx = ui.ctx().clone();
    // The dialog owns the keyboard: focus is always on one of its controls.
    if !ids
        .iter()
        .any(|(_, id)| ctx.memory(|memory| memory.has_focus(*id)))
    {
        ctx.memory_mut(|memory| memory.request_focus(ids[0].1));
    }
    let mut choice = None;
    content.allocate_ui_with_layout(
        egui::vec2(inner.width(), layout.button_height.max(24.0)),
        egui::Layout::right_to_left(Align::Center),
        |row| {
            if theme::primary_action(
                row,
                ids[0].1,
                "Save",
                layout.button_height,
                true,
                theme::BG_CARD,
            )
            .activated
            {
                choice = Some(Choice::Save);
            }
            if theme::secondary_action(
                row,
                ids[1].1,
                "Don't Save",
                layout.button_height,
                true,
                theme::BG_CARD,
            )
            .activated
            {
                choice = Some(Choice::DontSave);
            }
            if theme::ghost_action(
                row,
                ids[2].1,
                "Cancel",
                false,
                layout.button_height,
                theme::BG_CARD,
            )
            .activated
            {
                choice = Some(Choice::Cancel);
            }
        },
    );
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        choice = Some(Choice::Cancel);
    }
    choice
}

/// Stable id of a control of the outside-workspace question: `allow`,
/// `cancel`, or the dialog itself.
pub fn outside_prompt_action_id(pane_id: &str, action: &str) -> egui::Id {
    egui::Id::unique(("made-outside-prompt", pane_id, action))
}

/// Ask once whether a folder outside the workspace may be read for this Made
/// session. The file always opens read-only; Escape is Cancel.
fn outside_prompt_ui(
    ui: &Ui,
    prompt: &crate::outside::OutsidePrompt,
    pane_id: &str,
) -> Option<bool> {
    let ids = [
        outside_prompt_action_id(pane_id, "allow"),
        outside_prompt_action_id(pane_id, "cancel"),
    ];
    let name = prompt
        .path
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(&prompt.path);
    let name = crate::sanitize::sanitize_display(name, 120);
    let folder = crate::sanitize::sanitize_display(&prompt.folder, 600);
    let path = crate::sanitize::sanitize_display(&prompt.path, 600);
    let mut allow = None;
    let modal = egui::Modal::new(outside_prompt_action_id(pane_id, "dialog"))
        .frame(theme::floating_frame())
        .show(ui.ctx(), |ui| {
            ui.set_width(380.0_f32.min(ui.ctx().content_rect().width() - 48.0));
            ui.label(
                RichText::new(format!("Open {name} outside the workspace?"))
                    .font(FontId::proportional(13.5))
                    .color(theme::TEXT_PRIMARY),
            );
            let where_from = match &prompt.server {
                Some(server) => format!(" on {server}"),
                None => String::new(),
            };
            ui.add(
                egui::Label::new(theme::micro(format!(
                    "It will open read-only. Allow read-only access to this folder{where_from} while Made is open?"
                )))
                .wrap(),
            );
            ui.add(
                egui::Label::new(theme::mono(
                    truncate_end(&folder, 72),
                    11.5,
                    theme::TEXT_SECONDARY,
                ))
                .truncate(),
            )
            .on_hover_text(folder);
            ui.add(
                egui::Label::new(theme::micro(truncate_end(&path, 72)))
                    .truncate(),
            )
            .on_hover_text(path);
            if !ids
                .iter()
                .any(|id| ui.ctx().memory(|memory| memory.has_focus(*id)))
            {
                ui.ctx()
                    .memory_mut(|memory| memory.request_focus(ids[0]));
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |row| {
                row.spacing_mut().item_spacing.x = 8.0;
                if theme::primary_action(row, ids[0], "Allow", 26.0, true, theme::BG_CARD)
                    .activated
                {
                    allow = Some(true);
                }
                if theme::ghost_action(row, ids[1], "Cancel", false, 26.0, theme::BG_CARD)
                    .activated
                {
                    allow = Some(false);
                }
            });
        });
    let escape = ui
        .ctx()
        .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if escape || modal.should_close() {
        allow = Some(false);
    }
    if allow.is_some() {
        ui.ctx().input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
        });
    }
    allow
}

/// Stable id of a control of the first question about agent tabs: `chat`,
/// `terminal`, or `cancel` for closing it without an answer.
pub fn mode_question_action_id(action: &str) -> egui::Id {
    egui::Id::unique(("made-mode-question", action))
}

/// The question before the first agent opens: in the chat or in the terminal.
/// Escape opens nothing.
pub(crate) fn mode_question_ui(model: &mut AppModel, ctx: &egui::Context) {
    let Some(agent) = model.mode_question() else {
        return;
    };
    let ids = ["chat", "terminal", "cancel"].map(mode_question_action_id);
    let mut answer = None;
    let modal = egui::Modal::new(mode_question_action_id("dialog"));
    let modal = modal.frame(theme::floating_frame()).show(ctx, |ui| {
        ui.set_width(400.0_f32.min(ctx.content_rect().width() - 48.0));
        ui.label(
            RichText::new(format!("How do you want to use {agent}?"))
                .font(FontId::proportional(13.5))
                .color(theme::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        for (name, text) in [
            (
                "Chat",
                "Made shows the conversation, with a message field, file changes and questions.",
            ),
            (
                "Terminal",
                "The agent's own interface runs in the terminal, as if you had started it there.",
            ),
        ] {
            ui.label(
                RichText::new(name)
                    .font(FontId::proportional(12.0))
                    .color(theme::TEXT_PRIMARY),
            );
            ui.add(egui::Label::new(theme::body(text)).wrap());
            ui.add_space(2.0);
        }
        ui.add(
            egui::Label::new(theme::micro(
                "Agents open this way from now on. You can switch in the tab at any time.",
            ))
            .wrap(),
        );
        ui.add_space(4.0);
        if !ids
            .iter()
            .any(|id| ctx.memory(|memory| memory.has_focus(*id)))
        {
            ctx.memory_mut(|memory| memory.request_focus(ids[0]));
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |row| {
            row.spacing_mut().item_spacing.x = 8.0;
            if theme::primary_action(row, ids[0], "Use the chat", 26.0, true, theme::BG_CARD)
                .activated
            {
                answer = Some(Some(TabMode::Chat));
            }
            if theme::secondary_action(row, ids[1], "Use the terminal", 26.0, true, theme::BG_CARD)
                .activated
            {
                answer = Some(Some(TabMode::Terminal));
            }
            if theme::ghost_action(row, ids[2], "Cancel", false, 26.0, theme::BG_CARD).activated {
                answer = Some(None);
            }
        });
    });
    let escape = ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    if escape || modal.should_close() {
        answer = Some(None);
    }
    if let Some(answer) = answer {
        // Its keys were for it alone.
        ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
            input.consume_key(egui::Modifiers::NONE, egui::Key::Space);
        });
        model.answer_mode_question(answer);
        ctx.request_repaint();
    }
}

/// Stable id of a control of the application's quit prompt: `save-all`,
/// `dont-save` or `cancel`.
pub fn quit_prompt_action_id(action: &str) -> egui::Id {
    egui::Id::unique(("made-quit-prompt", action))
}

/// The prompt that asks, once, what to do with every document that has unsaved
/// edits when the window is asked to close: Save All, Don't Save or Cancel.
/// Escape is Cancel.
pub(crate) fn quit_prompt_ui(model: &mut AppModel, ctx: &egui::Context) {
    if !model.quit_prompt_open() {
        return;
    }
    let documents = model.unsaved_documents();
    let saving = model.quit_is_saving();
    let note = model.quit_note().map(str::to_owned);
    let mut choice = None;
    let ids = [
        quit_prompt_action_id("save-all"),
        quit_prompt_action_id("dont-save"),
        quit_prompt_action_id("cancel"),
    ];
    let modal = egui::Modal::new(egui::Id::unique("made-quit-prompt")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(
            RichText::new("Save changes before quitting?")
                .font(FontId::proportional(13.5))
                .color(theme::TEXT_PRIMARY),
        );
        ui.label(theme::micro(if documents.len() == 1 {
            "This file has unsaved changes:".to_owned()
        } else {
            format!("These {} files have unsaved changes:", documents.len())
        }));
        if let Some(note) = note.as_deref() {
            ui.label(theme::micro(note.to_owned()));
        }
        for document in &documents {
            let name = document
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            ui.label(theme::mono(
                truncate_end(&sanitize_display(&name, 120), 48),
                11.5,
                theme::TEXT_SECONDARY,
            ))
            .on_hover_text(sanitize_display(&document.path.display().to_string(), 600));
        }
        if !ids
            .iter()
            .any(|id| ctx.memory(|memory| memory.has_focus(*id)))
        {
            ctx.memory_mut(|memory| memory.request_focus(ids[0]));
        }
        ui.horizontal(|row| {
            row.with_layout(egui::Layout::right_to_left(Align::Center), |row| {
                if theme::primary_action(row, ids[0], "Save All", 26.0, !saving, theme::BG_CARD)
                    .activated
                    && !saving
                {
                    choice = Some(crate::app::QuitChoice::SaveAll);
                }
                if theme::secondary_action(row, ids[1], "Don't Save", 26.0, !saving, theme::BG_CARD)
                    .activated
                    && !saving
                {
                    choice = Some(crate::app::QuitChoice::DontSave);
                }
                if theme::ghost_action(row, ids[2], "Cancel", false, 26.0, theme::BG_CARD).activated
                {
                    choice = Some(crate::app::QuitChoice::Cancel);
                }
            });
        });
    });
    if modal.should_close() && !saving {
        choice = Some(crate::app::QuitChoice::Cancel);
    }
    if let Some(choice) = choice {
        model.answer_quit(ctx, choice);
    }
}

/// Whether `focused` is no widget, or one in `rect` of the layer of `ui`: not in
/// a menu, a popup or a window over it.
fn focus_is_in(ui: &Ui, focused: Option<egui::Id>, rect: egui::Rect) -> bool {
    let Some(focused) = focused else {
        return true;
    };
    ui.ctx()
        .read_response(focused)
        .is_some_and(|widget| widget.layer_id == ui.layer_id() && rect.intersects(widget.rect))
}

pub fn url_card_action_id(pane_id: &str, action: &str) -> egui::Id {
    egui::Id::unique(("made-url-card", pane_id, action))
}

/// Rows enough for the longest host (255 characters) even at one character
/// per row, so wrapping never elides any of it.
const URL_DIALOG_MAX_ROWS: usize = 255;
/// Space kept between the dialog and the edges of the pane body.
const URL_DIALOG_MARGIN: f32 = 16.0;
const URL_DIALOG_MAX_WIDTH: f32 = 560.0;
/// `theme::floating_frame`'s inner margin and corner radius.
const URL_DIALOG_PADDING: f32 = 14.0;
const URL_DIALOG_RADIUS: u8 = 10;
/// Narrowest content column that still reviews a host; below it Open stays
/// disabled.
const URL_DIALOG_MIN_TEXT_WIDTH: f32 = 160.0;
/// Tallest the full-URL block grows before it scrolls.
const URL_DIALOG_URL_MAX_HEIGHT: f32 = 180.0;
/// Inner padding of the full-URL block.
const URL_DIALOG_URL_PADDING: f32 = 8.0;
/// Dims the pane behind the dialog, like the floating shadows' black.
pub(crate) const URL_DIALOG_SCRIM: Color32 = Color32::from_black_alpha(120);
const URL_DIALOG_REASON: &str = "Widen the pane to review this link";

/// The laid-out dialog for one frame.
pub(crate) struct UrlDialogLayout {
    /// The dialog, centered over the pane body.
    pub rect: egui::Rect,
    title: Arc<egui::Galley>,
    host: Arc<egui::Galley>,
    url: Arc<egui::Galley>,
    /// Visible height of the full-URL block; longer URLs scroll in it.
    url_height: f32,
    /// Whether the whole host fits in the dialog; Open needs it.
    pub reviewable: bool,
}

fn url_dialog_job(text: &str, font: FontId, color: Color32, width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width: width,
            max_rows: URL_DIALOG_MAX_ROWS,
            break_anywhere: true,
            overflow_character: None,
        },
        ..Default::default()
    };
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job
}

/// Lays out the dialog for `body`. Nothing in it is ever shortened: the host
/// wraps, and the full URL wraps inside a block that scrolls once it is
/// taller than [`URL_DIALOG_URL_MAX_HEIGHT`] or the room the pane leaves.
pub(crate) fn url_dialog_layout(
    ui: &Ui,
    body: egui::Rect,
    layout: &Layout,
    card: &crate::url_open::UrlCard,
) -> UrlDialogLayout {
    use crate::url_open::UrlOrigin;
    let width = (body.width() - 2.0 * URL_DIALOG_MARGIN)
        .clamp(2.0 * URL_DIALOG_PADDING + 1.0, URL_DIALOG_MAX_WIDTH);
    let inner = width - 2.0 * URL_DIALOG_PADDING;
    let title = match &card.origin {
        UrlOrigin::Local => "Open link in browser?".to_owned(),
        UrlOrigin::Remote(server) => format!(
            "Open link in browser? \u{2014} from {}",
            sanitize_display(server, 40)
        ),
    };
    let galley = |text: &str, font: FontId, color: Color32, width: f32| {
        ui.painter()
            .layout_job(url_dialog_job(text, font, color, width))
    };
    let title = galley(
        &title,
        FontId::proportional(13.0),
        theme::TEXT_SECONDARY,
        inner,
    );
    let host = galley(
        &sanitize_display(card.url.host(), 255),
        FontId::proportional(16.0),
        theme::TEXT_PRIMARY,
        inner,
    );
    let url = galley(
        &sanitize_display(card.url.as_str(), 2048),
        FontId::monospace(11.5),
        theme::TEXT_SECONDARY,
        inner - 2.0 * URL_DIALOG_URL_PADDING,
    );
    let url_row = url.rows.first().map_or(url.size().y, |row| row.height());
    let block = |height: f32| height + 2.0 * URL_DIALOG_URL_PADDING;
    // Everything but the URL block's scrolling part.
    let fixed = 2.0 * URL_DIALOG_PADDING
        + title.size().y
        + host.size().y
        + layout.button_height.max(24.0)
        + 3.0 * layout.gap;
    let available = (body.height() - 2.0 * URL_DIALOG_MARGIN).max(0.0);
    let reviewable = inner >= URL_DIALOG_MIN_TEXT_WIDTH && fixed + block(url_row) <= available;
    let reason = if reviewable { 0.0 } else { layout.gap + 14.0 };
    let url_height = url
        .size()
        .y
        .min(URL_DIALOG_URL_MAX_HEIGHT)
        .min(available - fixed - reason - block(0.0))
        .max(url_row);
    let height = fixed + reason + block(url_height);
    let top = if height <= body.height() {
        body.center().y - height / 2.0
    } else {
        body.top()
    };
    let rect = egui::Rect::from_min_size(
        egui::pos2(body.center().x - width / 2.0, top),
        egui::vec2(width, height),
    );
    UrlDialogLayout {
        rect,
        title,
        host,
        url,
        url_height,
        reviewable,
    }
}

/// The dialog over the pane that asked to open a URL: a scrim over the pane
/// body that takes every pointer event, the title, the whole host, the full
/// URL in a scrolling block, and the only controls that act on it. Open and
/// Copy wait for the arming delay; Dismiss is immediate. It never takes
/// keyboard input.
fn url_dialog_ui(
    ui: &mut Ui,
    body: egui::Rect,
    dialog: &UrlDialogLayout,
    layout: &Layout,
    card: &crate::url_open::UrlCard,
    pane_id: &str,
    focus: Option<crate::url_open::UrlCardAction>,
) -> Option<crate::url_open::UrlCardAction> {
    use crate::url_open::UrlCardAction;
    // The scrim claims pointer input over the whole pane body, so a click
    // meant for the dialog never reaches the terminal or the program in it.
    ui.interact(
        body,
        url_card_action_id(pane_id, "scrim"),
        Sense::click_and_drag(),
    );
    let bottom = layout.card_radius;
    ui.painter().rect_filled(
        body,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: bottom,
            se: bottom,
        },
        URL_DIALOG_SCRIM,
    );
    let rect = dialog.rect;
    ui.interact(
        rect,
        url_card_action_id(pane_id, "card"),
        Sense::click_and_drag(),
    );
    let radius = CornerRadius::same(URL_DIALOG_RADIUS);
    // A dialog taller than a short pane must not paint over the chrome.
    let painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(body));
    painter.add(theme::SHADOW_FLOAT.as_shape(rect, radius));
    painter.rect(
        rect,
        radius,
        theme::BG_CARD,
        Stroke::new(1.0, theme::BORDER),
        StrokeKind::Inside,
    );
    let now = std::time::Instant::now();
    let armed = card.armed(now);
    let settled = card.settled(now);
    if let Some(left) = card.arming_left(now) {
        ui.ctx().request_repaint_after(left);
    }
    let inner = rect.shrink(URL_DIALOG_PADDING);
    let mut content = ui.new_child(
        UiBuilder::new()
            .id_salt(("made-url-dialog", pane_id))
            .max_rect(inner)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    content.set_clip_rect(rect.intersect(body));
    content.spacing_mut().item_spacing = egui::vec2(layout.gap, layout.gap);
    content.add(egui::Label::new(dialog.title.clone()).selectable(false));
    if !dialog.reviewable {
        // First after the title, so it stays visible in a short pane.
        content.add(egui::Label::new(theme::micro(URL_DIALOG_REASON)).truncate());
    }
    content.add(egui::Label::new(dialog.host.clone()));
    egui::Frame::NONE
        .fill(theme::BG_ELEVATED)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(URL_DIALOG_URL_PADDING as i8))
        .show(&mut content, |ui| {
            ui.set_width(inner.width() - 2.0 * URL_DIALOG_URL_PADDING);
            egui::ScrollArea::vertical()
                .id_salt(("made-url-dialog-url", pane_id))
                .max_height(dialog.url_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(egui::Label::new(dialog.url.clone()));
                });
        });
    let mut action = None;
    content.allocate_ui_with_layout(
        egui::vec2(inner.width(), layout.button_height.max(24.0)),
        egui::Layout::right_to_left(Align::Center),
        |row| {
            let open = theme::primary_action(
                row,
                url_card_action_id(pane_id, "open"),
                "Open",
                layout.button_height,
                armed,
                theme::BG_CARD,
            );
            open.response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, armed, "Open link in browser")
            });
            if open.activated && armed {
                action = Some(UrlCardAction::Open);
            }
            if focus == Some(UrlCardAction::Open) {
                theme::paint_focus_ring(
                    row,
                    open.response.rect,
                    CornerRadius::same(6),
                    theme::BG_CARD,
                );
            }
            let copy = theme::secondary_action(
                row,
                url_card_action_id(pane_id, "copy"),
                "Copy",
                layout.button_height,
                settled,
                theme::BG_CARD,
            );
            if copy.activated && settled {
                action = Some(UrlCardAction::Copy);
            }
            if focus == Some(UrlCardAction::Copy) {
                theme::paint_focus_ring(
                    row,
                    copy.response.rect,
                    CornerRadius::same(6),
                    theme::BG_CARD,
                );
            }
            let dismiss = theme::ghost_action(
                row,
                url_card_action_id(pane_id, "dismiss"),
                "Dismiss",
                false,
                layout.button_height,
                theme::BG_CARD,
            );
            if dismiss.activated {
                action = Some(UrlCardAction::Dismiss);
            }
            if focus == Some(UrlCardAction::Dismiss) {
                theme::paint_focus_ring(
                    row,
                    dismiss.response.rect,
                    CornerRadius::same(6),
                    theme::BG_CARD,
                );
            }
        },
    );
    action
}

fn paint_header(ui: &Ui, rect: egui::Rect, layout: &Layout, top_rounded: bool) {
    let radius = if top_rounded {
        CornerRadius {
            nw: layout.card_radius,
            ne: layout.card_radius,
            sw: 0,
            se: 0,
        }
    } else {
        CornerRadius::ZERO
    };
    ui.painter().rect_filled(rect, radius, theme::BG_HEADER);
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.bottom() - 0.5),
            egui::pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::BORDER_HEADER),
    );
}

// ── Shared cards ────────────────────────────────────────────────────────────

fn unavailable_card(ui: &mut Ui, layout: &Layout, title: &str, message: &str) {
    let rect = ui.max_rect();
    theme::paint_card(ui.painter(), rect, layout, theme::BG_CARD);
    let header = egui::Rect::from_min_size(
        rect.min,
        egui::vec2(rect.width(), layout.card_header_height),
    );
    paint_header(ui, header, layout, true);
    let mut header_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(header.shrink2(egui::vec2(layout.header_padding_x, 0.0)))
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    theme::section_label(&mut header_ui, "EXPLORER");
    theme::paint_card_border(ui, rect, layout);
    let body = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 10.0, header.bottom() + 10.0),
        egui::pos2(rect.right() - 10.0, rect.bottom() - 10.0),
    );
    let mut body_ui = ui.new_child(UiBuilder::new().max_rect(body));
    egui::Frame::new()
        .fill(theme::ERROR_TINT)
        .stroke(Stroke::new(1.0, theme::ERROR))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(&mut body_ui, |ui| {
            ui.label(
                RichText::new(title)
                    .font(FontId::proportional(13.0))
                    .color(theme::ERROR),
            );
            ui.label(theme::body(sanitize_display(message, 600)));
        });
}

/// Paints the prompt; returns `true` when Enter in the secret field submits it.
fn ssh_prompt_card(
    ui: &mut Ui,
    class: &crate::remote_session::SshPromptClass,
    draft: &mut String,
) -> bool {
    let mut submitted = false;
    match class {
        crate::remote_session::SshPromptClass::ChangedHostKey { .. } => {
            ui.label(theme::body("the remote host key changed and was refused"));
        }
        crate::remote_session::SshPromptClass::UnknownHost { text } => {
            ui.label(theme::body(
                "This host is not trusted yet. Approve only if the fingerprint matches.",
            ));
            ui.label(theme::body(sanitize_display(text, 700)));
            ui.label(theme::micro(
                "Approve sends yes. Reject cancels the attempt.",
            ));
        }
        crate::remote_session::SshPromptClass::Secret { text } => {
            ui.label(theme::body(sanitize_display(text, 400)));
            let response = ssh_text_edit(ui, "prompt", draft, true);
            submitted =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        }
    }
    submitted
}

fn remote_open_card(ui: &mut Ui, layout: &Layout, workbench: &mut Workbench) {
    let available = ui.max_rect();
    let width = (available.width() - 48.0).clamp(220.0, 560.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(available.left() + 24.0, available.top() + 24.0),
        egui::vec2(width, 220.0),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    let needs_consent = workbench.remote_needs_consent();
    let needs_update = workbench.remote_needs_update();
    let update_failed = workbench.remote_update_failed();
    let auth = workbench.remote_auth();
    let disconnected = workbench.remote_can_reconnect();
    let detail = workbench
        .remote_detail()
        .unwrap_or("Remote session")
        .to_owned();
    egui::Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(1.0, theme::BORDER_HEADER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(&mut child, |ui| {
            ui.label(
                RichText::new(if disconnected {
                    "Connection lost"
                } else if needs_update {
                    "Companion update"
                } else {
                    "SSH"
                })
                .font(FontId::proportional(13.0))
                .color(if disconnected {
                    theme::ERROR
                } else {
                    theme::TEXT_PRIMARY
                }),
            );
            ui.label(theme::body(sanitize_display(&detail, 500)));
            if workbench.remote_needs_host_approval() {
                ui.label(theme::body(
                    "This host is not in the trust file. Approve only the fingerprint below. Nothing is sent until you do.",
                ));
                match workbench.remote_host_fingerprint() {
                    Some(fingerprint) => {
                        ui.label(theme::body(sanitize_display(fingerprint, 120)));
                    }
                    None => {
                        ui.label(theme::micro(
                            "No fingerprint was provided. Approval is still required, and none was assumed.",
                        ));
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Approve host").clicked() {
                        workbench.approve_unknown_host();
                    }
                    if ui.button("Cancel").clicked() {
                        workbench.deny_unknown_host();
                    }
                });
            }
            if needs_consent {
                ui.label(theme::micro(
                    "Cancel writes nothing. Approval is stored for this server and version only.",
                ));
                ui.horizontal(|ui| {
                    if ui.button("Approve companion").clicked() {
                        workbench.grant_remote_consent();
                    }
                    if ui.button("Cancel").clicked() {
                        workbench.deny_remote_consent();
                    }
                });
            }
            if needs_update {
                ui.label(theme::body(
                    "The installed companion for this version differs from the packaged files. Updating replaces only Made's private companion directory.",
                ));
                let version = sanitize_display(crate::APP_VERSION, 40);
                let target = workbench
                    .remote_update_target()
                    .map(|target| sanitize_display(target, 80))
                    .unwrap_or_else(|| "the detected target".to_owned());
                ui.label(theme::micro(format!("Version {version} · {target}")));
                ui.label(theme::micro(
                    "This approval applies to this attempt only. Running sessions keep their processes; nothing else is written or deleted.",
                ));
                ui.horizontal(|ui| {
                    let label = if update_failed {
                        "Retry update"
                    } else {
                        "Update companion"
                    };
                    if ui.button(label).clicked() {
                        if update_failed {
                            workbench.retry_remote_update();
                        } else {
                            workbench.approve_remote_update();
                        }
                    }
                    if ui.button("Not now").clicked() {
                        workbench.refuse_remote_update();
                    }
                });
            }
            if let Some(class) = auth {
                // A prompt appears while the terminal still owns focus. Focus the
                // secret field once so typing does not go to the terminal and
                // submit an empty password. The flag prevents re-focusing after
                // the user deliberately clicks away.
                if matches!(
                    class,
                    crate::remote_session::SshPromptClass::Secret { .. }
                ) {
                    if let Some(prompt_id) = workbench.remote_prompt_id() {
                        let key = egui::Id::unique(("made-ssh-prompt-focus", prompt_id));
                        let first = ui
                            .ctx()
                            .data(|data| data.get_temp::<bool>(key).is_none());
                        let field = ssh_field_id("prompt");
                        // A live prompt hidden for a pass loses its hold.
                        // Re-hold when the field was not painted last pass, but
                        // not after the user deliberately clicked away from it
                        // or while another live SSH field owns the hold.
                        let repainted = ui.ctx().read_response(field).is_none();
                        let other_field_held =
                            held_ssh_field(ui.ctx()).is_some_and(|held| held != field);
                        if first || (repainted && !other_field_held) {
                            ui.memory_mut(|memory| memory.request_focus(field));
                            hold_ssh_field(ui.ctx(), field);
                            ui.ctx()
                                .data_mut(|data| data.insert_temp(key, true));
                        }
                    }
                }
                if let Some(draft) = workbench.remote_prompt_draft() {
                    if ssh_prompt_card(ui, &class, draft) {
                        workbench.submit_remote_auth(true);
                    }
                }
                let changed = matches!(
                    class,
                    crate::remote_session::SshPromptClass::ChangedHostKey { .. }
                );
                ui.horizontal(|ui| {
                    if !changed && ui.button("Approve").clicked() {
                        workbench.submit_remote_auth(true);
                    }
                    if ui
                        .button(if changed { "Refuse key" } else { "Cancel" })
                        .clicked()
                    {
                        workbench.submit_remote_auth(false);
                    }
                });
            }
            if disconnected {
                ui.horizontal(|ui| {
                    if ui.button("Reconnect").clicked() {
                        let _ = workbench.reconnect_remote();
                    }
                    if workbench.remote_can_start_new_session()
                        && ui.button("Start new session").clicked()
                    {
                        let _ = workbench.start_new_remote_session();
                    }
                });
            }
            let _ = layout;
        });
}

/// Neutral state of a remote tab that is still connecting. The error card is
/// reserved for real failures.
fn terminal_connecting_card(ui: &mut Ui, message: &str) {
    let available = ui.max_rect();
    let width = (available.width() - 48.0).clamp(200.0, 520.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(available.left() + 24.0, available.top() + 24.0),
        egui::vec2(width, 72.0),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    egui::Frame::new()
        .fill(theme::BG_ELEVATED)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(&mut child, |ui| {
            ui.label(
                RichText::new("Connecting…")
                    .font(FontId::proportional(13.0))
                    .color(theme::TEXT_PRIMARY),
            );
            ui.label(theme::body(sanitize_display(message, 500)));
        });
}

fn terminal_unavailable_card(
    ui: &mut Ui,
    layout: &Layout,
    message: &str,
    explorer_available: bool,
) {
    let available = ui.max_rect();
    let width = (available.width() - 48.0).clamp(200.0, 520.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(available.left() + 24.0, available.top() + 24.0),
        egui::vec2(width, 104.0),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    egui::Frame::new()
        .fill(theme::ERROR_TINT)
        .stroke(Stroke::new(1.0, theme::ERROR))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(&mut child, |ui| {
            ui.label(
                RichText::new("Terminal unavailable")
                    .font(FontId::proportional(13.0))
                    .color(theme::ERROR),
            );
            ui.label(theme::body(sanitize_display(message, 500)));
            if explorer_available {
                ui.label(theme::micro(
                    "The explorer remains available; Made never blocks input on a terminal failure.",
                ));
            } else {
                ui.label(theme::micro(
                    "The remote folder did not open. Reconnect and retry after the companion is available.",
                ));
            }
            let _ = layout;
        });
}

/// The dismiss control of one notice-line failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeDismiss {
    Failure,
    Report,
    Notice(crate::app::ScreenNotice),
}

impl NoticeDismiss {
    const ALL: [Self; 6] = [
        Self::Failure,
        Self::Report,
        Self::Notice(crate::app::ScreenNotice::Address),
        Self::Notice(crate::app::ScreenNotice::Notice),
        Self::Notice(crate::app::ScreenNotice::Tree),
        Self::Notice(crate::app::ScreenNotice::Launch),
    ];

    fn id(self) -> egui::Id {
        picker_control_id(match self {
            Self::Failure => "dismiss-failure",
            Self::Report => "dismiss-report",
            Self::Notice(crate::app::ScreenNotice::Address) => "dismiss-address",
            Self::Notice(crate::app::ScreenNotice::Notice) => "dismiss-notice",
            Self::Notice(crate::app::ScreenNotice::Tree) => "dismiss-tree",
            Self::Notice(crate::app::ScreenNotice::Launch) => "dismiss-launch",
        })
    }

    fn command(self) -> ScreenCommand {
        match self {
            Self::Failure => ScreenCommand::DismissFailure,
            Self::Report => ScreenCommand::DismissReport,
            Self::Notice(kind) => ScreenCommand::DismissNotice(kind),
        }
    }
}

/// One contextual notice line; with `dismiss`, an icon-only Dismiss control
/// sits at its end. Returns whether that control was activated.
fn notice_strip(
    ui: &mut Ui,
    layout: &Layout,
    fill: Color32,
    tone: Color32,
    text: &str,
    tooltip: &str,
    dismiss: Option<egui::Id>,
) -> bool {
    let height = notice_height(layout);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        fill,
        Stroke::NONE,
        StrokeKind::Inside,
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
        CornerRadius::same(2),
        tone,
    );
    ui.painter().text(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        "!",
        FontId::proportional(10.5),
        tone,
    );
    let control = if dismiss.is_some() {
        theme::icon_action_extent(24.0) + 4.0
    } else {
        0.0
    };
    theme::paint_ellipsized(
        ui.painter(),
        egui::pos2(rect.left() + 20.0, rect.center().y - 7.0),
        text,
        FontId::proportional(10.5),
        tone,
        (rect.width() - 28.0 - control).max(20.0),
    );
    response.on_hover_text(sanitize_display(tooltip, 700));
    let Some(id) = dismiss else {
        return false;
    };
    let extent = theme::icon_action_extent(24.0);
    let mut slot = ui.new_child(
        UiBuilder::new()
            .max_rect(egui::Rect::from_center_size(
                egui::pos2(rect.right() - 3.0 - extent / 2.0, rect.center().y),
                egui::Vec2::splat(extent),
            ))
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    dismiss_action(&mut slot, id, fill)
}

/// Icon-only Dismiss control of a screen notice. Escape while it is focused
/// dismisses only that notice (see `screen_keyboard`).
fn dismiss_action(ui: &mut Ui, id: egui::Id, gap: Color32) -> bool {
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            egui::EventFilter {
                tab: false,
                horizontal_arrows: false,
                vertical_arrows: false,
                escape: true,
            },
        );
    });
    theme::icon_action(ui, id, theme::IconGlyph::Close, "Dismiss", false, 24.0, gap).activated
}

fn log_level_tone(level: crate::diagnostics::LogLevel) -> (Color32, Color32) {
    match level {
        crate::diagnostics::LogLevel::Info => (theme::INFO, theme::INFO_TINT),
        crate::diagnostics::LogLevel::Warn => (theme::WARNING, theme::WARNING_TINT),
        crate::diagnostics::LogLevel::Error => (theme::ERROR, theme::ERROR_TINT),
    }
}

fn log_issue_tone(severity: LogIssueSeverity) -> (Color32, Color32) {
    match severity {
        LogIssueSeverity::Warning => (theme::WARNING_TINT, theme::WARNING),
        LogIssueSeverity::Error => (theme::ERROR_TINT, theme::ERROR),
    }
}

fn diagnostics_section(ui: &mut Ui, label: &str) {
    ui.add_space(8.0);
    theme::section_label(ui, label);
}

fn diagnostics_rows(ui: &mut Ui, id: &str, rows: &[(&str, String)]) {
    if ui.available_width() < 560.0 {
        for (label, value) in rows {
            ui.label(theme::micro(*label));
            ui.add(
                egui::Label::new(theme::mono(
                    sanitize_display(value, 900),
                    10.5,
                    theme::TEXT_SECONDARY,
                ))
                .wrap(),
            )
            .on_hover_text(sanitize_display(value, 900));
            ui.add_space(2.0);
        }
        return;
    }
    let value_width = (ui.available_width() - 130.0).max(120.0);
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.label(theme::micro(*label));
                ui.allocate_ui_with_layout(
                    egui::vec2(value_width, 16.0),
                    egui::Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(theme::mono(
                                sanitize_display(value, 900),
                                10.5,
                                theme::TEXT_SECONDARY,
                            ))
                            .truncate(),
                        )
                        .on_hover_text(sanitize_display(value, 900));
                    },
                );
                ui.end_row();
            }
        });
}

/// Session-map unread indicator. The API's pulse can be zero while unread is
/// true; render the plain word rather than "unread×0".
pub fn unread_label(unread: bool, prompt_pulse: u32) -> Option<String> {
    if unread {
        if prompt_pulse == 0 {
            Some("unread".to_owned())
        } else {
            Some(format!("unread×{prompt_pulse}"))
        }
    } else if prompt_pulse > 0 {
        Some(format!("unread×{prompt_pulse}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::claude_code::workspace_claude_branded;
    use crate::integrations::grok::workspace_grok_branded;
    use crate::integrations::{GROK, OPENCODE};
    use crate::tui::TerminalTarget;
    use std::ffi::OsString;
    use std::sync::MutexGuard;

    static APP_PATH_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn the_outside_prompt_shows_the_folder_and_answers_allow_cancel_and_escape() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let prompt = crate::outside::OutsidePrompt {
            path: "/srv/outside/pic.png".to_owned(),
            folder: "/srv/outside".to_owned(),
            server: Some("workshop".to_owned()),
            pending: crate::outside::OutsidePending::LocalOpen {
                path: "/srv/outside/pic.png".into(),
                folder: "/srv/outside".into(),
                line: None,
                anchor: None,
            },
        };
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            };
            let mut answer = None;
            let mut output = ctx.run_ui(input, |ui| {
                answer = outside_prompt_ui(ui, &prompt, "pane");
            });
            output.textures_delta.clear();
            (answer, output)
        };
        let texts = |output: &egui::FullOutput| {
            fn find(shape: &egui::Shape, found: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(text) => found.push(text.galley.job.text.clone()),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| find(shape, found)),
                    _ => {}
                }
            }
            let mut found = Vec::new();
            for clipped in &output.shapes {
                find(&clipped.shape, &mut found);
            }
            found
        };
        let allow = outside_prompt_action_id("pane", "allow");
        let cancel = outside_prompt_action_id("pane", "cancel");
        let first = frame(Vec::new());
        assert!(first.0.is_none());
        let second = frame(Vec::new());
        assert!(second.0.is_none());
        assert!(
            ctx.memory(|memory| memory.has_focus(allow)),
            "Allow has focus"
        );
        let shown = texts(&second.1).join(" ");
        assert!(shown.contains("pic.png") && shown.contains("/srv/outside"));
        assert!(
            shown.contains("workshop"),
            "a server folder names the server"
        );

        let press = |at: egui::Pos2, pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let cancel_at = ctx.read_response(cancel).unwrap().rect.center();
        frame(vec![
            egui::Event::PointerMoved(cancel_at),
            press(cancel_at, true),
        ]);
        let cancelled = frame(vec![press(cancel_at, false)]);
        assert_eq!(cancelled.0, Some(false));

        frame(Vec::new());
        let allow_at = ctx.read_response(allow).unwrap().rect.center();
        frame(vec![
            egui::Event::PointerMoved(allow_at),
            press(allow_at, true),
        ]);
        let allowed = frame(vec![press(allow_at, false)]);
        assert_eq!(allowed.0, Some(true));

        let escaped = frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert_eq!(escaped.0, Some(false));
    }

    #[test]
    fn uninstalling_the_browser_takes_a_deliberate_second_click() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut state = AboutBrowserUi {
            browser: Some(crate::browser::AboutBrowser {
                version: "Chrome for Testing 1".to_owned(),
                downloaded: true,
                refused: false,
            }),
            ..AboutBrowserUi::default()
        };
        let mut time = 0.0;
        let mut frame = |state: &mut AboutBrowserUi, events: Vec<egui::Event>| {
            time += 0.05;
            let input = egui::RawInput {
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut asked = None;
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(600.0);
                asked = browser_section(ui, state, &Layout::for_window(1280.0, 760.0));
            });
            output.textures_delta.clear();
            asked
        };
        let rect = |part: &str| {
            let id = about_browser_id().with(part);
            ctx.read_response(id).map(|response| response.rect)
        };
        let click = |at: egui::Pos2, pressed| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let press = |frame: &mut dyn FnMut(Vec<egui::Event>) -> Option<BrowserAction>, at| {
            frame(click(at, true)).or(frame(click(at, false)))
        };
        frame(&mut state, Vec::new());
        frame(&mut state, Vec::new());
        let trash = rect("uninstall").unwrap().center();

        // A double click on the bin only asks.
        for _ in 0..2 {
            assert!(press(&mut |events| frame(&mut state, events), trash).is_none());
            assert!(state.confirming);
            frame(&mut state, Vec::new());
        }
        let cancel = rect("cancel").unwrap().center();
        assert!(press(&mut |events| frame(&mut state, events), cancel).is_none());
        assert!(!state.confirming);
        frame(&mut state, Vec::new());
        // The check does not act before it could be read.
        assert!(press(&mut |events| frame(&mut state, events), trash).is_none());
        frame(&mut state, Vec::new());
        let confirm = rect("confirm").unwrap().center();
        assert!(press(&mut |events| frame(&mut state, events), confirm).is_none());
        assert!(state.confirming);
        for _ in 0..20 {
            frame(&mut state, Vec::new());
        }
        let asked = press(&mut |events| frame(&mut state, events), confirm);
        assert!(matches!(asked, Some(BrowserAction::Uninstall)));
        assert!(!state.confirming);
    }

    #[test]
    fn a_refused_browser_can_be_switched_to_the_download() {
        for (downloaded, refused, offered) in [(false, true, true), (false, false, false)] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut state = AboutBrowserUi {
                browser: Some(crate::browser::AboutBrowser {
                    version: "Chrome installed on this computer".to_owned(),
                    downloaded,
                    refused,
                }),
                ..AboutBrowserUi::default()
            };
            let mut frame = |events: Vec<egui::Event>| {
                let input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                let mut asked = None;
                let mut output = ctx.run_ui(input, |ui| {
                    ui.set_width(600.0);
                    asked = browser_section(ui, &mut state, &Layout::for_window(1280.0, 760.0));
                });
                output.textures_delta.clear();
                (output, asked)
            };
            frame(Vec::new());
            let (output, _) = frame(Vec::new());
            let label = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Switch to Chrome for Testing" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            });
            assert_eq!(label.is_some(), offered);
            let Some(at) = label else { continue };
            let button = |pressed| {
                vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            let asked = frame(button(true)).1.or(frame(button(false)).1);
            assert!(matches!(asked, Some(BrowserAction::AskAgain)));
        }
    }

    #[test]
    fn command_enter_never_overrides_another_action_that_took_enter() {
        if crate::isolated_home::isolated(
            "ui::tests::command_enter_never_overrides_another_action_that_took_enter",
        ) {
            return;
        }
        use crate::open_workspace::LaunchKind;
        let temp = tempfile::tempdir().unwrap();
        let picker = crate::workspace_picker::WorkspacePicker::new(temp.path()).unwrap();
        let model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::Picker {
                picker,
                error: None,
            },
            crate::app::AppOptions::new(),
        );
        let ctx = egui::Context::default();
        let keyboard = |command: &mut Option<ScreenCommand>| {
            let raw = egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                screen_keyboard(&model, ui, (true, false), command)
            });
            output.textures_delta.clear();
        };
        // Another action owns this Enter: it is not replaced by a launch.
        let mut command = Some(ScreenCommand::SaveForm);
        keyboard(&mut command);
        assert!(matches!(command, Some(ScreenCommand::SaveForm)));
        let mut command = Some(ScreenCommand::Navigate("/tmp".to_owned()));
        keyboard(&mut command);
        assert!(matches!(command, Some(ScreenCommand::Navigate(_))));
        // A focused TUI button took the Enter too: Terminal is still the
        // Cmd/Ctrl+Enter target, and only one launch runs.
        let mut command = Some(ScreenCommand::Launch(LaunchKind::Tui(OPENCODE)));
        keyboard(&mut command);
        assert!(matches!(
            command,
            Some(ScreenCommand::Launch(LaunchKind::Terminal))
        ));
        // Otherwise Cmd/Ctrl+Enter opens Terminal.
        let mut command = None;
        keyboard(&mut command);
        assert!(matches!(
            command,
            Some(ScreenCommand::Launch(LaunchKind::Terminal))
        ));
    }

    #[test]
    fn every_vendored_mark_of_the_product_resolves() {
        let mut vendored = 0;
        for entry in crate::integrations::PRODUCT {
            if let Mark::Vendored(name) = entry.descriptor().mark {
                vendored += 1;
                assert!(
                    crate::explorer_icons::icon_by_file_name(name).is_some(),
                    "{name} is not an explorer icon"
                );
                // Resolution is cached: the second lookup returns the same icon.
                assert_eq!(vendored_mark(name), vendored_mark(name));
            }
        }
        assert!(vendored > 0, "no product integration has a vendored mark");
    }

    /// Serializes and restores app-path environment variables for unit tests
    /// that must construct a real `Workbench`. `Drop` restores every variable
    /// even if the test panics.
    struct IsolatedAppPaths {
        _guard: MutexGuard<'static, ()>,
        saved: Vec<(&'static str, Option<OsString>)>,
        _temp: tempfile::TempDir,
    }

    impl IsolatedAppPaths {
        fn new() -> Self {
            let guard = APP_PATH_ENV_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let temp = tempfile::tempdir().expect("isolated app-path tempdir");
            let home = temp.path().join("home");
            let tmp = temp.path().join("tmp");
            let runtime = temp.path().join("runtime");
            let roaming = temp.path().join("appdata").join("roaming");
            let local = temp.path().join("appdata").join("local");
            for directory in [&home, &tmp, &runtime, &roaming, &local] {
                std::fs::create_dir_all(directory).expect("isolated app-path directory");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700))
                    .expect("runtime permissions");
            }

            let variables = [
                "HOME",
                "USERPROFILE",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "XDG_CACHE_HOME",
                "TMPDIR",
                "XDG_RUNTIME_DIR",
                "APPDATA",
                "LOCALAPPDATA",
            ];
            let saved = variables
                .iter()
                .map(|key| (*key, std::env::var_os(key)))
                .collect();
            std::env::set_var("HOME", &home);
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("XDG_CONFIG_HOME", temp.path().join("config"));
            std::env::set_var("XDG_DATA_HOME", temp.path().join("data"));
            std::env::set_var("XDG_STATE_HOME", temp.path().join("state"));
            std::env::set_var("XDG_CACHE_HOME", temp.path().join("cache"));
            std::env::set_var("TMPDIR", temp.path());
            std::env::set_var("XDG_RUNTIME_DIR", &runtime);
            std::env::set_var("APPDATA", &roaming);
            std::env::set_var("LOCALAPPDATA", &local);

            Self {
                _guard: guard,
                saved,
                _temp: temp,
            }
        }
    }

    impl Drop for IsolatedAppPaths {
        fn drop(&mut self) {
            for (key, value) in &self.saved {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }

    fn text_rect(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        fn visit(shape: &egui::Shape, needle: &str, best: &mut Option<egui::Rect>) {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                    *best = Some(egui::Rect::from_min_size(text.pos, text.galley.size()));
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, needle, best);
                    }
                }
                _ => {}
            }
        }
        let mut best = None;
        for clipped in &output.shapes {
            visit(&clipped.shape, needle, &mut best);
        }
        best
    }

    fn fill_rects(output: &egui::FullOutput) -> Vec<(egui::Rect, egui::Color32)> {
        fn visit(shape: &egui::Shape, rects: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Rect(rect) => rects.push((rect.rect, rect.fill)),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, rects);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut rects);
        }
        rects
    }

    #[test]
    fn unread_with_zero_pulse_renders_the_word() {
        assert_eq!(unread_label(true, 0).as_deref(), Some("unread"));
        assert_eq!(unread_label(true, 3).as_deref(), Some("unread×3"));
        assert_eq!(unread_label(false, 2).as_deref(), Some("unread×2"));
        assert_eq!(unread_label(false, 0), None);
    }

    #[test]
    fn tab_strip_group_icons_shrink_the_focused_portion_then_the_slots_then_drop() {
        // A 26px tab: the last icon's fill ends one trailing pixel (and, for
        // a 24px target, 2px of target padding) before the edge, so its right
        // gap equals its top gap; the pad is (tab height - target) / 2.
        let plan = |others, plain, min, limit| group_icon_plan(others, plain, min, limit, 26.0);
        // Room to spare: nothing shrinks, no cap.
        assert_eq!(plan(0, 150.0, 96.0, 600.0), (150.0, 24.0, 0));
        assert_eq!(plan(12, 150.0, 96.0, 600.0), (150.0, 24.0, 12));
        // The focused portion shrinks first, never below its minimum; four
        // 24px targets and the 1px pad take 97px.
        assert_eq!(plan(4, 150.0, 96.0, 220.0), (123.0, 24.0, 4));
        assert_eq!(plan(4, 150.0, 96.0, 193.0), (96.0, 24.0, 4));
        // Then the icon targets, from 24px down to 18px (4px pad at 18).
        assert_eq!(plan(4, 150.0, 96.0, 182.5), (96.0, 21.0, 4));
        assert_eq!(plan(4, 150.0, 96.0, 172.0), (96.0, 18.0, 4));
        // Only then trailing icons drop out.
        assert_eq!(plan(4, 150.0, 96.0, 150.0), (96.0, 18.0, 2));
        assert_eq!(plan(4, 150.0, 96.0, 90.0), (96.0, 18.0, 0));
        // A tab already at its minimum width keeps it.
        assert_eq!(plan(2, 90.0, 96.0, 100.0), (90.0, 18.0, 0));
        // A compact 24px tab needs no pad at 24px targets.
        assert_eq!(
            group_icon_plan(4, 150.0, 96.0, 192.0, 24.0),
            (96.0, 24.0, 4)
        );
        // The last fill's right gap equals its top gap at every target width.
        for tab_height in [26.0_f32, 24.0] {
            for slot in [18.0_f32, 19.5, 21.0, 24.0] {
                let fill = slot.min(MEMBER_ICON_FILL);
                let right = (slot - fill) / 2.0 + icon_trailing_pad(slot, tab_height);
                let top = (tab_height - fill) / 2.0;
                assert!((right - top).abs() < 0.001, "{tab_height} {slot}");
                assert!(fill >= WORKSPACE_TAB_ICON_SIZE + 2.0 - 0.001);
            }
        }
        for (tab_height, limit) in [26.0, 24.0]
            .into_iter()
            .flat_map(|height| (0..500).step_by(7).map(move |limit| (height, limit as f32)))
        {
            for others in 0..12 {
                let (plain, slot, shown) = group_icon_plan(others, 150.0, 96.0, limit, tab_height);
                assert!((96.0..=150.0).contains(&plain), "{plain}");
                assert!(
                    (GROUP_ICON_SLOT_MIN..=GROUP_ICON_EXTENT).contains(&slot),
                    "{slot}"
                );
                assert!(shown <= others);
                if shown == others {
                    let width = plain + icon_extent(slot, shown, tab_height);
                    let floor = 96.0 + icon_extent(GROUP_ICON_SLOT_MIN, others, tab_height);
                    assert!(width <= limit.max(floor) + 0.01, "{width} in {limit}");
                }
            }
        }
    }

    #[test]
    fn tab_strip_drop_aim_zones_gaps_and_empty_space() {
        use egui::{pos2, Rect};
        let strip = Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 38.0));
        let tab = |left: f32| Rect::from_min_max(pos2(left, 6.0), pos2(left + 100.0, 32.0));
        // Slots 0, 1, 3 visible; slot 2 is hidden between slots 1 and 3.
        let visible = [(0, tab(0.0)), (1, tab(110.0)), (3, tab(220.0))];
        let from_tab = DragOrigin {
            slot: 0,
            member: false,
        };
        let aim =
            |x: f32, origin: DragOrigin| drop_aim(Some(pos2(x, 20.0)), strip, &visible, origin);
        // Over its own slot: no outcome.
        assert_eq!(aim(50.0, from_tab), (DropOutcome::None, Some(0)));
        assert_eq!(aim(5.0, from_tab).0, DropOutcome::None);
        // Slot 1: left quarter and gap reorder, the center groups.
        assert_eq!(
            aim(115.0, from_tab),
            (DropOutcome::Reorder { before: 1 }, Some(1))
        );
        assert_eq!(
            aim(160.0, from_tab),
            (DropOutcome::Group { target: 1 }, Some(1))
        );
        assert_eq!(
            aim(205.0, from_tab),
            (DropOutcome::Reorder { before: 2 }, Some(1))
        );
        // The gap between slots 1 and 3 inserts before the right-hand tab.
        assert_eq!(
            aim(215.0, from_tab),
            (DropOutcome::Reorder { before: 3 }, None)
        );
        // Empty strip space after the last visible tab: after it, before the
        // hidden ones.
        assert_eq!(
            aim(450.0, from_tab),
            (DropOutcome::Reorder { before: 4 }, None)
        );
        // Outside the strip, no outcome.
        assert_eq!(
            drop_aim(Some(pos2(450.0, 80.0)), strip, &visible, from_tab).0,
            DropOutcome::None
        );
        assert_eq!(
            drop_aim(None, strip, &visible, from_tab).0,
            DropOutcome::None
        );
        // A member icon of slot 1: no outcome at its group's center, extract
        // before or after at its edges.
        let from_member = DragOrigin {
            slot: 1,
            member: true,
        };
        assert_eq!(aim(160.0, from_member).0, DropOutcome::None);
        assert_eq!(
            aim(115.0, from_member).0,
            DropOutcome::Reorder { before: 1 }
        );
        assert_eq!(
            aim(205.0, from_member).0,
            DropOutcome::Reorder { before: 2 }
        );
        assert_eq!(aim(50.0, from_member).0, DropOutcome::Group { target: 0 });
    }

    #[test]
    fn bounded_tabs_keep_the_active_tab_and_offer_overflow() {
        let widths = vec![120.0, 120.0, 120.0, 120.0];
        let (visible, overflow) = bounded_tab_indices(&widths, Some(0), &[], 380.0, 4.0, None);
        assert!(overflow);
        assert!(visible.contains(&0));
        assert!(visible.len() < widths.len());

        let (visible, overflow) = bounded_tab_indices(&widths, Some(3), &[], 380.0, 4.0, None);
        assert!(overflow);
        assert!(visible.contains(&3), "active tab must stay visible");

        let (visible, overflow) = bounded_tab_indices(&widths, Some(3), &[], 1_000.0, 4.0, None);
        assert!(!overflow);
        assert_eq!(visible, vec![0, 1, 2, 3]);
    }

    #[test]
    fn bounded_tabs_keep_the_preferred_tabs_before_the_others() {
        let widths = vec![100.0; 6];
        // Room for three: the active tab, then the preferred ones in order.
        let fit = |active, preferred: &[usize]| {
            bounded_tab_indices(&widths, active, preferred, 350.0, 4.0, None).0
        };
        assert_eq!(fit(Some(0), &[]), [0, 1, 2]);
        assert_eq!(fit(Some(0), &[0, 1, 5]), [0, 1, 5]);
        assert_eq!(fit(Some(4), &[0, 1, 5]), [0, 1, 4]);
        assert_eq!(fit(Some(0), &[5]), [0, 1, 5]);
    }

    #[test]
    fn bounded_tabs_of_mixed_widths_leave_from_the_right() {
        // 410 for the tabs beside the overflow trigger and its gap.
        let fit = |widths: &[f32], preferred: &[usize], budget: f32| {
            let available = budget + OVERFLOW_TRIGGER_WIDTH + 4.0;
            bounded_tab_indices(widths, Some(0), preferred, available, 4.0, None).0
        };
        // A narrower window: the last tab leaves, not a wide one before it.
        assert_eq!(fit(&[100.0, 200.0, 100.0], &[0, 1, 2], 210.0), [0]);
        // A tab dragged past the hidden ones is not brought back for its size.
        let widths = [100.0, 200.0, 200.0, 200.0, 100.0];
        assert_eq!(fit(&widths, &[0, 1], 410.0), [0, 1]);
        // Nor is the tab a wide selected one was exchanged with.
        let picked = bounded_tab_indices(
            &[100.0, 200.0, 200.0, 100.0],
            Some(2),
            &[2, 0, 1],
            410.0 + OVERFLOW_TRIGGER_WIDTH + 4.0,
            4.0,
            None,
        );
        assert_eq!(picked.0, [0, 2]);
    }

    #[test]
    fn drag_aim_reads_the_overflow_list_top_to_bottom() {
        use egui::{pos2, Rect};
        let row = |index, top: f32, member| ListRow {
            index,
            rect: Rect::from_min_max(pos2(300.0, top), pos2(500.0, top + 40.0)),
            member,
        };
        // Slot 0 is a visible group with one member listed; 2 and 3 hidden.
        let geometry = StripGeometry {
            strip: Rect::from_min_max(pos2(0.0, 0.0), pos2(500.0, 38.0)),
            header: Rect::from_min_max(pos2(0.0, 6.0), pos2(500.0, 32.0)),
            gap: 4.0,
            slots: vec![(0, Rect::from_min_max(pos2(0.0, 6.0), pos2(400.0, 32.0)))],
            list: Some(ListGeometry {
                rect: Rect::from_min_max(pos2(290.0, 30.0), pos2(510.0, 200.0)),
                gap: 4.0,
                rows: vec![
                    row(0, 40.0, true),
                    row(2, 84.0, false),
                    row(3, 128.0, false),
                ],
            }),
        };
        let aim = |y: f32, slot, member| {
            let aim = drag_aim(Some(pos2(350.0, y)), &geometry, DragOrigin { slot, member });
            (aim.outcome, aim.in_list)
        };
        let reorder = |before| (DropOutcome::Reorder { before }, true);
        assert_eq!(
            aim(20.0, 2, false),
            (DropOutcome::Reorder { before: 1 }, false)
        );
        assert_eq!(
            aim(45.0, 2, false),
            (DropOutcome::Group { target: 0 }, true)
        );
        assert_eq!(aim(45.0, 0, true), (DropOutcome::None, true));
        assert_eq!(aim(86.0, 0, false), reorder(2));
        assert_eq!(
            aim(104.0, 0, false),
            (DropOutcome::Group { target: 2 }, true)
        );
        assert_eq!(aim(104.0, 2, false), (DropOutcome::None, true));
        assert_eq!(aim(122.0, 0, false), reorder(3));
        assert_eq!(aim(126.0, 0, false), reorder(3));
        assert_eq!(aim(190.0, 0, false), reorder(4));
    }

    #[test]
    fn bounded_tabs_reserve_the_trailing_plus_and_overflow_trigger() {
        let widths = vec![120.0, 120.0, 120.0];
        // 3 tabs + gaps leave no room for the trailing plus: overflow is required
        // and the plus width/gap must still be reserved from the tab budget.
        let (visible, overflow) =
            bounded_tab_indices(&widths, Some(0), &[], 380.0, 4.0, Some(28.0));
        assert!(overflow);
        assert_eq!(visible, vec![0, 1]);
        // 3 tabs + gaps + plus fits without an overflow trigger.
        let (visible, overflow) =
            bounded_tab_indices(&widths, Some(0), &[], 420.0, 4.0, Some(28.0));
        assert!(!overflow);
        assert_eq!(visible, vec![0, 1, 2]);
    }

    #[test]
    fn screen_rows_are_cached_until_the_tree_or_refresh_changes() {
        if crate::isolated_home::isolated(
            "ui::tests::screen_rows_are_cached_until_the_tree_or_refresh_changes",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        for index in 0..100 {
            std::fs::create_dir(temp.path().join(format!("dir-{index:03}"))).unwrap();
        }
        let picker = crate::workspace_picker::WorkspacePicker::new(temp.path()).unwrap();
        let mut model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::Picker {
                picker,
                error: None,
            },
            crate::app::AppOptions::new(),
        );
        let ctx = egui::Context::default();
        model.sync_screen(&ctx);
        let first = model.screen_rows();
        let second = model.screen_rows();
        assert_eq!(first.len(), 100);
        assert!(
            Arc::ptr_eq(&first, &second),
            "unchanged tree must reuse sanitized rows"
        );
        std::fs::rename(temp.path().join("dir-050"), temp.path().join("renamed-050")).unwrap();
        model.screen_refresh();
        let third = model.screen_rows();
        assert!(!Arc::ptr_eq(&first, &third));
        assert!(third.iter().any(|row| row.name == "renamed-050"));
        assert!(third.iter().all(|row| row.name != "dir-050"));
        model.screen_toggle(0);
        let expanded = model.screen_rows();
        assert!(!Arc::ptr_eq(&third, &expanded));
        model.shutdown();
    }

    #[test]
    fn picker_target_names_the_current_folder() {
        if crate::isolated_home::isolated("ui::tests::picker_target_names_the_current_folder") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let picker = crate::workspace_picker::WorkspacePicker::new(temp.path()).unwrap();
        let model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::Picker {
                picker,
                error: None,
            },
            crate::app::AppOptions::new(),
        );
        let target = picker_current_target(&model).expect("picker target");
        assert_eq!(
            target,
            temp.path().canonicalize().unwrap().display().to_string()
        );
    }

    #[test]
    fn diagnostics_metrics_bucket_and_heartbeat_age_advance() {
        let ctx = egui::Context::default();
        let mut first_output = ctx.run_ui(
            egui::RawInput {
                time: Some(1.0),
                ..Default::default()
            },
            |_| {},
        );
        first_output.textures_delta.clear();
        let first = diagnostics_metrics_bucket(&ctx);
        let mut second_output = ctx.run_ui(
            egui::RawInput {
                time: Some(1.3),
                ..Default::default()
            },
            |_| {},
        );
        second_output.textures_delta.clear();
        let second = diagnostics_metrics_bucket(&ctx);
        assert!(second > first, "metrics cache bucket must advance");

        let now = std::time::Instant::now();
        let last = now - std::time::Duration::from_millis(1500);
        let age = heartbeat_age(Some(last), now).expect("heartbeat age");
        assert!(age >= std::time::Duration::from_millis(1500));
    }

    #[test]
    fn diagnostics_metrics_cache_refreshes_counters_while_open() {
        let _app_paths = IsolatedAppPaths::new();
        let temp = tempfile::tempdir().unwrap();
        let mut model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::waiting_for_picker(),
            crate::app::AppOptions::new(),
        );
        model.open_plan(
            crate::workspace::LaunchPlan::open(
                temp.path(),
                crate::workspace::WorkspaceSource::Picker,
            )
            .unwrap(),
        );
        model.ensure_workbench();
        let id = model.active_workspace_id().expect("active workspace");
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let raw = |time: f64| egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw(1.0), |ui| model.ui(ui));
        output.textures_delta.clear();
        model.logic(&ctx);
        let workbench = model.workspace(id).unwrap();
        let first = workbench.diagnostics_metrics_cache(&ctx);
        assert!(first.text.contains("counters:"));

        model.workspace_mut(id).unwrap().set_explorer_width(380.0);
        let mut output = ctx.run_ui(raw(1.3), |ui| model.ui(ui));
        output.textures_delta.clear();
        model.logic(&ctx);
        let second = model.workspace(id).unwrap().diagnostics_metrics_cache(&ctx);
        assert!(
            !Arc::ptr_eq(&first, &second),
            "a new time bucket must rebuild the metrics report"
        );
        assert_eq!(
            model
                .workspace(id)
                .unwrap()
                .metrics()
                .counters()
                .explorer_layout_changes,
            1,
            "the layout change must reach the live report"
        );
        assert!(second.text.contains("explorer_layout_changes=1"));
        model.shutdown();
    }

    #[test]
    fn shutdown_window_close_frame_does_not_paint_the_workspace() {
        let _app_paths = IsolatedAppPaths::new();
        let temp = tempfile::tempdir().unwrap();
        let mut model = AppModel::from_launch(
            crate::workspace::WorkspaceLaunch::waiting_for_picker(),
            crate::app::AppOptions::new(),
        );
        model.open_plan(
            crate::workspace::LaunchPlan::open(
                temp.path(),
                crate::workspace::WorkspaceSource::Picker,
            )
            .unwrap(),
        );
        model.ensure_workbench();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw(), |ui| model.ui(ui));
        output.textures_delta.clear();
        assert!(
            !output.shapes.is_empty(),
            "the live workspace must render before shutdown"
        );
        assert!(
            text_rect(&output, "Terminal unavailable").is_none(),
            "the live terminal must not show the unavailable card"
        );

        // eframe runs `logic` (which observes the close request and shuts the
        // app down) and then `ui` in the same frame. The shutdown frame must
        // not paint the now-removed terminal's error card.
        model.shutdown();
        let frames = model.ui_frame_count();
        let mut output = ctx.run_ui(raw(), |ui| model.ui(ui));
        output.textures_delta.clear();
        assert!(
            text_rect(&output, "Terminal unavailable").is_none(),
            "shutdown must not paint the terminal-unavailable card"
        );
        assert!(
            !fill_rects(&output)
                .iter()
                .any(|(_, fill)| *fill == theme::ERROR_TINT),
            "shutdown must not paint an error-tinted card"
        );
        assert!(
            output.shapes.is_empty(),
            "shutdown must not render the workspace"
        );
        assert_eq!(
            model.ui_frame_count(),
            frames,
            "a shutdown UI pass must not count as a rendered frame"
        );
    }

    #[test]
    fn diagnostics_status_pill_renders_shapes() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = Layout::for_window(1280.0, 800.0);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let (pill, _) = ui
                .allocate_exact_size(egui::vec2(100.0, layout.status_pill_height), Sense::hover());
            let mut pill_ui = ui.new_child(UiBuilder::new().max_rect(pill));
            status_pill_ui(
                &mut pill_ui,
                IntegrationStatus::Inactive,
                "OpenCode is not running.",
                &layout,
            );
        });
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();
    }

    #[test]
    fn log_issue_severity_selects_warning_or_error_tone() {
        assert_eq!(
            log_issue_tone(LogIssueSeverity::Warning),
            (theme::WARNING_TINT, theme::WARNING)
        );
        assert_eq!(
            log_issue_tone(LogIssueSeverity::Error),
            (theme::ERROR_TINT, theme::ERROR)
        );
    }

    #[test]
    fn workspace_busy_status_pulse_is_subtle_and_periodic() {
        let period = WORKSPACE_TAB_BUSY_PULSE_PERIOD;
        assert!(
            (1.5..=2.0).contains(&period),
            "the busy pulse period must stay gentle: {period}"
        );
        let bright = workspace_busy_status_alpha(period * 0.25);
        let dim = workspace_busy_status_alpha(period * 0.75);
        assert_eq!(bright, 255, "the pulse must reach full opacity");
        let dim_opacity = dim as f32 / 255.0;
        assert!(
            (dim_opacity - WORKSPACE_TAB_BUSY_PULSE_MIN).abs() < 0.01,
            "the pulse minimum must stay around 0.35: {dim_opacity}"
        );
        assert!(dim < bright, "the pulse must change opacity");
        let sample = 0.137;
        assert_eq!(
            workspace_busy_status_alpha(sample),
            workspace_busy_status_alpha(sample + period),
            "the pulse must repeat with its period"
        );
    }

    #[test]
    fn workspace_busy_status_pulse_asks_only_for_frames_that_show_it() {
        let alpha = |time| i32::from(workspace_busy_status_alpha(time));
        let even = (0..1800).map(|at| f64::from(at) / 1000.0);
        let greatest = even
            .map(|time| (alpha(time + 0.05) - alpha(time)).abs())
            .max()
            .unwrap();
        // Frames come a little late, or as the display allows.
        for late in [0.0, 0.002, 0.008] {
            let (mut time, mut frames, mut seen) = (0.3, 0, (255, 0));
            while time < 18.3 {
                let next = time + next_busy_step(time).as_secs_f64() + late;
                let changed = (alpha(next) - alpha(time)).abs();
                assert!(changed <= greatest + 3, "{changed} at {time}");
                time = next;
                frames += 1;
                seen = (seen.0.min(alpha(time)), seen.1.max(alpha(time)));
            }
            assert!((200..=245).contains(&frames), "{frames} in ten periods");
            assert!(seen.0 <= 92 && seen.1 >= 252, "{seen:?}");
        }
    }

    #[test]
    fn workspace_tab_width_keeps_long_labels_wider_than_before() {
        for (width, height, max, old_label) in
            [(720.0, 480.0, 230.0, 114.0), (1280.0, 800.0, 280.0, 154.0)]
        {
            let layout = Layout::for_window(width, height);
            let long_label = "workspace-with-a-long-label-that-clamps";
            let tab_width = workspace_tab_width(long_label, &layout);
            assert!((tab_width - max).abs() < f32::EPSILON, "{tab_width}");
            assert!(workspace_tab_label_width(tab_width) - old_label >= 12.0 - f32::EPSILON);

            let typical_label = "typical-label";
            let old_typical_label = typical_label.chars().count() as f32 * 6.2 + 38.0 - 36.0;
            let typical = workspace_tab_label_width(workspace_tab_width(typical_label, &layout));
            assert!(typical - old_typical_label >= 12.0 - f32::EPSILON);
        }
    }

    #[test]
    fn tab_labels_are_sanitized_bounded_and_named_after_folders() {
        let hostile = format!("a\nb\u{202e}c{}", "x".repeat(300));
        let label = bounded_label(&hostile).unwrap();
        assert!(
            !label.contains('\n') && !label.contains('\u{202e}'),
            "{label:?}"
        );
        assert!(
            label.chars().count() <= WORKSPACE_TAB_LABEL_MAX_CHARS,
            "{label}"
        );
        assert!(label.starts_with('a'), "{label}");
        assert_eq!(bounded_label(" \u{202e} "), None);
        assert_eq!(folder_name("/work/made/crates/made-app"), "made-app");
        assert_eq!(folder_name("/var/log/"), "log");
        assert_eq!(folder_name("/"), "/");
        assert_eq!(folder_name("/home/me/dir com espaço"), "dir com espaço");
    }

    #[test]
    fn a_tab_names_only_its_most_urgent_status() {
        use SessionActivity::{Attention, Busy, Idle};
        assert_eq!(sessions_status_word(&[]), None);
        assert_eq!(sessions_status_word(&[Idle, Busy]), Some("Running"));
        assert_eq!(sessions_status_word(&[Busy; 9]), Some("Running"));
        let attention = sessions_status_word(&[Busy, Attention, Idle, Attention]);
        assert_eq!(attention, Some("Needs attention"));
        assert_eq!(
            workspace_tab_accessible_label("OpenCode", attention),
            "OpenCode — Needs attention"
        );
        assert_eq!(workspace_tab_accessible_label("alpha", None), "alpha");
    }

    #[test]
    fn grok_build_brand_follows_a_running_tui_or_open_sessions_and_yields_to_opencode() {
        let grok = TerminalTarget::Tui(GROK);
        let shell = TerminalTarget::Shell;
        let opencode = TerminalTarget::Tui(OPENCODE);
        let authority = made_remote::protocol::AuthorityId([7; 16]);
        let remote_grok = TerminalTarget::RemoteGrok { authority };
        let remote_shell = TerminalTarget::RemoteShell { authority };
        assert!(workspace_grok_branded(false, grok, true, 0));
        assert!(workspace_grok_branded(false, shell, true, 2));
        assert!(workspace_grok_branded(false, grok, false, 1));
        assert!(!workspace_grok_branded(false, grok, false, 0));
        assert!(!workspace_grok_branded(false, shell, true, 0));
        assert!(!workspace_grok_branded(false, opencode, true, 0));
        assert!(!workspace_grok_branded(true, grok, true, 3));
        assert!(!workspace_grok_branded(true, shell, true, 3));
        // A remote tab's branding comes from its own server state: a directly
        // launched remote grok is branded before any session, an owned open
        // session brands a remote shell tab, and OpenCode keeps precedence.
        assert!(workspace_grok_branded(false, remote_grok, true, 0));
        assert!(!workspace_grok_branded(false, remote_grok, false, 0));
        assert!(workspace_grok_branded(false, remote_shell, false, 2));
        assert!(!workspace_grok_branded(true, remote_grok, true, 3));
    }

    #[test]
    fn claude_code_brand_yields_to_opencode_but_not_to_remote_grok_presentation() {
        // Present Claude Code brands the tab on its own, locally and remotely,
        // including over open remote Grok Build sessions.
        assert!(workspace_claude_branded(false, true));
        assert!(!workspace_claude_branded(false, false));
        // OpenCode keeps its label, icon and dots.
        assert!(!workspace_claude_branded(true, true));
    }

    #[test]
    fn a_remote_claude_tab_shows_owned_session_dots_and_the_local_tooltip_title() {
        use crate::integrations::claude_code::follow::{ClaudeActivity, ClaudeTab};
        use made_remote::protocol::{ClaudeActivity as Remote, ClaudeSessionInfo, RemotePath};
        use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState};

        let session = |id: &str, recency, activity, title: &str| ClaudeSessionInfo {
            session_id: id.to_owned(),
            pid: 40 + recency as u32,
            cwd: Some(RemotePath::new(format!("/srv/{id}").into_bytes()).unwrap()),
            activity,
            title: title.to_owned(),
            recency,
            nested: false,
        };
        let mut tab = ClaudeTab::new(0, false);
        tab.apply_remote_sessions(&[
            session("old", 1, Remote::Busy, "Older"),
            session("new", 2, Remote::Attention, "Newest\u{202e}"),
        ]);
        // One dot per live owned session, in attachment order, with the
        // hook-derived status.
        assert_eq!(
            tab.dots(),
            vec![ClaudeActivity::Busy, ClaudeActivity::Attention]
        );
        // Without a protocol status the latest session's sanitized hook title
        // is the tooltip title; the remote terminal title is not read.
        assert_eq!(tab.tooltip_title(Some("Remote title")), "Newest");
        assert_eq!(tab.directory().as_deref(), Some("/srv/new"));
        // A live protocol status applies to the latest session, and the tab's
        // own remote terminal title leads the tooltip.
        tab.note_protocol(ProtocolEvent::Status {
            app: ProtocolApp::ClaudeCode,
            state: ProtocolState::Working,
            title: None,
        });
        assert_eq!(tab.dots(), vec![ClaudeActivity::Busy, ClaudeActivity::Busy]);
        assert_eq!(tab.tooltip_title(Some("Remote title")), "Remote title");
        // A nested session never takes the tab over.
        let mut nested = session("nested", 3, Remote::Idle, "Nested");
        nested.nested = true;
        tab.apply_remote_sessions(&[session("new", 2, Remote::Idle, "Newest"), nested]);
        assert_eq!(tab.directory().as_deref(), Some("/srv/new"));
        // It shares the current session's dot, which shows the protocol status.
        assert_eq!(tab.dots(), vec![ClaudeActivity::Busy]);
        // No session and no protocol: the default title.
        tab.apply_remote_sessions(&[]);
        tab.note_shell_prompt();
        assert!(!tab.present());
        assert_eq!(tab.tooltip_title(Some("Remote title")), "Claude Code");
    }

    #[test]
    fn a_tab_tooltip_tells_each_fact_on_its_own_line_mark_and_color() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        egui_extras::install_image_loaders(&ctx);
        let mut tab = WorkspaceTabInfo {
            id: WorkspaceId(1),
            label: "Fix login".to_owned(),
            path: "/srv/app".to_owned(),
            branch: Some("feat/login".to_owned()),
            ssh: Some(TabHost {
                name: "prod".to_owned(),
                address: "deploy@prod.example.org:2222".to_owned(),
                state: None,
            }),
            brand: Some(TabBrand {
                entry: crate::integrations::CLAUDE_CODE,
                title: Some("Fix login".to_owned()),
                shown: Some("Fix login".to_owned()),
            }),
            sessions: vec![SessionActivity::Idle, SessionActivity::Attention],
            launch_kinds: Vec::new(),
            file_member: None,
        };
        let member = TabMember::Workspace(tab.id);
        // Each painted run with its color, and the left edge of its line.
        let painted = |tab: &WorkspaceTabInfo| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                tab_tooltip_ui(ui, tab, member);
            });
            output.textures_delta.clear();
            let mut lines = Vec::new();
            for clipped in &output.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    let job = &text.galley.job;
                    let runs: Vec<_> = job
                        .sections
                        .iter()
                        .map(|run| {
                            let range = run.byte_range.start.0..run.byte_range.end.0;
                            (job.text[range].to_owned(), run.format.color)
                        })
                        .collect();
                    lines.push((text.pos.x, runs));
                }
            }
            lines
        };
        let run = |text: &str, color| (text.to_owned(), color);
        let lines = painted(&tab);
        let told: Vec<_> = lines.iter().map(|(_, runs)| runs.clone()).collect();
        assert_eq!(
            told,
            [
                vec![run("Fix login", theme::TEXT_PRIMARY)],
                vec![
                    run("Needs attention", theme::WARNING),
                    // Runs of one color are joined.
                    run(" · Claude Code", theme::TEXT_TERTIARY),
                ],
                vec![
                    run("/srv/", theme::TEXT_TERTIARY),
                    run("app", theme::TEXT_PRIMARY),
                ],
                vec![run("feat/login", theme::INFO)],
                vec![
                    run("SSH: ", theme::ACCENT),
                    run("prod", theme::TEXT_PRIMARY),
                    run(" (deploy@prod.example.org:2222)", theme::TEXT_TERTIARY),
                ],
            ]
        );
        let left = lines[0].0;
        assert!(lines.iter().all(|(x, _)| (x - left).abs() < 0.5));
        assert_eq!(
            TabTooltip::new(&tab, member).text(),
            "Fix login\nNeeds attention · Claude Code\n/srv/app\nfeat/login\n\
             SSH: prod (deploy@prod.example.org:2222)"
        );

        // A plain local tab says only what it has.
        tab.brand = None;
        tab.sessions.clear();
        tab.ssh = None;
        tab.branch = None;
        tab.label = "/".to_owned();
        tab.path = "/".to_owned();
        assert_eq!(TabTooltip::new(&tab, member).text(), "/\n/");
        assert_eq!(painted(&tab).len(), 2);
    }

    #[test]
    fn a_diff_keeps_its_file_icon_under_a_git_badge_beside_the_ssh_one() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        egui_extras::install_image_loaders(&ctx);
        let icon = egui::Rect::from_min_size(egui::pos2(40.0, 40.0), egui::Vec2::splat(16.0));
        let cutout = Color32::from_rgb(1, 2, 3);
        let host = TabHost {
            name: "dev".to_owned(),
            address: "dev:22".to_owned(),
            state: None,
        };
        // The centers of the badges' cutout discs.
        let badges = |is_diff: bool, ssh: Option<&TabHost>| -> Vec<egui::Pos2> {
            let file = crate::workbench::FileTabMember {
                label: "main.rs".to_owned(),
                path: "/repo/main.rs".to_owned(),
                mode: "DIFF",
                is_diff,
                dirty: false,
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint_file_tab_leading(ui, icon, &file, ssh, theme::TEXT_PRIMARY, cutout);
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Circle(circle) if circle.fill == cutout => Some(circle.center),
                    _ => None,
                })
                .collect()
        };
        let (top, bottom) = (egui::pos2(52.5, 42.2), egui::pos2(52.5, 52.5));
        assert!(badges(false, None).is_empty());
        assert_eq!(badges(true, None), [bottom]);
        assert_eq!(badges(false, Some(&host)), [bottom]);
        assert_eq!(badges(true, Some(&host)), [top, bottom]);
    }

    #[test]
    fn file_member_keeps_slot_width_invariant_and_routes_actions() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = Layout::for_window(1280.0, 800.0);

        let make_tab = |is_diff: bool, dirty: bool| WorkspaceTabInfo {
            id: WorkspaceId(1),
            label: "made".to_owned(),
            path: "/repo/made".to_owned(),
            branch: None,
            ssh: None,
            brand: None,
            sessions: Vec::new(),
            launch_kinds: Vec::new(),
            file_member: Some(crate::workbench::FileTabMember {
                label: "README.md".to_owned(),
                path: "/repo/made/README.md".to_owned(),
                mode: if is_diff { "DIFF" } else { "EDITOR" },
                is_diff,
                dirty,
            }),
        };

        let file_focused_tab = make_tab(false, true);
        let terminal_focused_tab = make_tab(false, true);

        // The file member joins the workspace tab as its focused member; the
        // terminal member is the companion icon. Focusing the terminal swaps
        // the pair, exactly like two workspace members.
        let mut strip_model = crate::tab_strip::TabStrip::default();
        strip_model.open(WorkspaceId(1));
        assert!(strip_model.ensure_file_member(WorkspaceId(1)));
        let slot_file = strip_model.slots()[0].clone();
        let view_file = SlotView {
            member_of: None,
            index: 0,
            slot: &slot_file,
            tab: &file_focused_tab,
            others: vec![(TabMember::Workspace(WorkspaceId(1)), &file_focused_tab)],
        };
        assert!(strip_model.focus(TabMember::Workspace(WorkspaceId(1))));
        let slot_term = strip_model.slots()[0].clone();
        let view_term = SlotView {
            member_of: None,
            index: 0,
            slot: &slot_term,
            tab: &terminal_focused_tab,
            others: vec![(TabMember::File(WorkspaceId(1)), &terminal_focused_tab)],
        };
        let plan_file = SlotPlan::new(&view_file, &layout, 600.0);
        let plan_term = SlotPlan::new(&view_term, &layout, 600.0);
        assert_eq!(
            plan_file.width(),
            plan_term.width(),
            "swapping between file and terminal must not change tab width"
        );
        assert_eq!(plan_file.shown, 1, "terminal companion icon is shown");
        assert_eq!(plan_term.shown, 1, "file companion icon is shown");

        // Tooltip and accessible name for file and diff members.
        assert_eq!(
            TabTooltip::new(&file_focused_tab, TabMember::File(WorkspaceId(1))).text(),
            "README.md\nEDITOR · Unsaved changes\n/repo/made/README.md"
        );

        let diff_tab = make_tab(true, false);
        assert_eq!(
            file_member_accessible_name(diff_tab.file_member.as_ref().unwrap(), None),
            "README.md (DIFF)"
        );

        // Render with file focused and click the terminal companion icon ->
        // emits `activate_member` for the terminal member.
        let strip = StripView {
            layout: &layout,
            active_member: Some(TabMember::File(WorkspaceId(1))),
            drag: DragView {
                area: egui::Rect::NOTHING,
                rows: false,
                pointer: None,
                dimmed: None,
                origin: None,
            },
        };
        let focus_cycle = [tab_slot_id(&slot_file)];
        let mut term_icon_rect = egui::Rect::NOTHING;
        let mut close_rect = egui::Rect::NOTHING;
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            workspace_tab_ui(
                ui,
                &view_file,
                &plan_file,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
            term_icon_rect = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(1)))
                .expect("terminal companion icon")
                .rect;
            close_rect = ui
                .ctx()
                .read_response(tab_slot_close_id(&slot_file))
                .expect("close button")
                .rect;
        });
        out.textures_delta.clear();

        // Click terminal companion icon.
        let click_input = |pos: egui::Pos2, pressed: bool| egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(click_input(term_icon_rect.center(), true), |ui| {
            workspace_tab_ui(
                ui,
                &view_file,
                &plan_file,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(click_input(term_icon_rect.center(), false), |ui| {
            workspace_tab_ui(
                ui,
                &view_file,
                &plan_file,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        assert_eq!(
            frame.activate_member,
            Some((TabMember::Workspace(WorkspaceId(1)), false))
        );
        assert!(frame.drag_started.is_none());

        // Click close `×` while file is focused -> emits `close_file`, not `close`.
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(click_input(close_rect.center(), true), |ui| {
            workspace_tab_ui(
                ui,
                &view_file,
                &plan_file,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(click_input(close_rect.center(), false), |ui| {
            workspace_tab_ui(
                ui,
                &view_file,
                &plan_file,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        assert_eq!(frame.close_file, Some(WorkspaceId(1)));
        assert_eq!(frame.close, None);

        // Render with terminal focused and click file companion icon ->
        // emits `activate_member` for the file member.
        let mut file_icon_rect = egui::Rect::NOTHING;
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            workspace_tab_ui(
                ui,
                &view_term,
                &plan_term,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
            file_icon_rect = ui
                .ctx()
                .read_response(tab_file_member_icon_id(WorkspaceId(1)))
                .expect("file companion icon")
                .rect;
        });
        out.textures_delta.clear();

        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(click_input(file_icon_rect.center(), true), |ui| {
            workspace_tab_ui(
                ui,
                &view_term,
                &plan_term,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(click_input(file_icon_rect.center(), false), |ui| {
            workspace_tab_ui(
                ui,
                &view_term,
                &plan_term,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        assert_eq!(
            frame.activate_member,
            Some((TabMember::File(WorkspaceId(1)), false))
        );
        assert!(frame.drag_started.is_none());
    }

    #[test]
    fn file_member_drag_ghost_group_order_and_keyboard_refocus() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = Layout::for_window(1280.0, 800.0);

        let a_file = crate::workbench::FileTabMember {
            label: "lib.rs".to_owned(),
            path: "/repo/lib.rs".to_owned(),
            mode: "EDITOR",
            is_diff: false,
            dirty: false,
        };
        let tab_a = WorkspaceTabInfo {
            id: WorkspaceId(1),
            label: "alpha".to_owned(),
            path: "/repo".to_owned(),
            branch: None,
            ssh: None,
            brand: None,
            sessions: Vec::new(),
            launch_kinds: Vec::new(),
            file_member: Some(a_file.clone()),
        };
        let tab_b = WorkspaceTabInfo {
            id: WorkspaceId(2),
            label: "beta".to_owned(),
            path: "/beta".to_owned(),
            branch: None,
            ssh: None,
            brand: None,
            sessions: Vec::new(),
            launch_kinds: Vec::new(),
            file_member: None,
        };

        // 1. A plain tab with an open file is a two-member group whose
        //    focused member is the file.
        let mut plain_model = crate::tab_strip::TabStrip::default();
        plain_model.open(WorkspaceId(1));
        assert!(plain_model.ensure_file_member(WorkspaceId(1)));
        let plain_slot = plain_model.slots()[0].clone();
        let plain_view = SlotView {
            member_of: None,
            index: 0,
            slot: &plain_slot,
            tab: &tab_a,
            others: vec![(TabMember::Workspace(WorkspaceId(1)), &tab_a)],
        };
        let plain_plan = SlotPlan::new(&plain_view, &layout, 600.0);
        assert_eq!(plain_plan.shown, 1);
        assert_eq!(other_icons_shown(&plain_view, &plain_plan), 1);

        // 2. Multi-workspace group (A, B) with A's file open: the file is the
        //    focused member, A's terminal icon sits first after the hairline,
        //    ahead of B's icon.
        let mut strip_model = crate::tab_strip::TabStrip::default();
        strip_model.open(WorkspaceId(1));
        strip_model.open(WorkspaceId(2));
        strip_model.group(1, 0, Some(TabMember::Workspace(WorkspaceId(1))));
        assert!(strip_model.ensure_file_member(WorkspaceId(1)));
        let group_slot = strip_model.slots()[0].clone();
        assert_eq!(group_slot.focused(), TabMember::File(WorkspaceId(1)));
        let group_view = SlotView {
            member_of: None,
            index: 0,
            slot: &group_slot,
            tab: &tab_a,
            others: vec![
                (TabMember::Workspace(WorkspaceId(1)), &tab_a),
                (TabMember::Workspace(WorkspaceId(2)), &tab_b),
            ],
        };
        let group_plan = SlotPlan::new(&group_view, &layout, 600.0);
        assert_eq!(group_plan.shown, 2);
        assert_eq!(other_icons_shown(&group_view, &group_plan), 2);

        // Space pressure dropping an icon must still report hidden icons.
        let tight_plan = SlotPlan::new(
            &group_view,
            &layout,
            workspace_tab_min_width(&layout) + 24.0,
        );
        assert!(tight_plan.shown < group_view.others.len());

        // Paint drag ghost with both file-focused and terminal-focused faces.
        let drag = TabDrag {
            source: DragSource::Slot(group_slot.key()),
            grab: egui::Vec2::ZERO,
            since: 0.0,
            over: None,
        };
        let strip = StripView {
            layout: &layout,
            active_member: Some(TabMember::File(WorkspaceId(1))),
            drag: DragView {
                area: egui::Rect::NOTHING,
                rows: false,
                pointer: None,
                dimmed: None,
                origin: None,
            },
        };
        let focus_cycle = [tab_slot_id(&group_slot)];
        let mut comp_rect = egui::Rect::NOTHING;
        let mut b_rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut frame = StripFrame::default();
            workspace_tab_ui(
                ui,
                &group_view,
                &group_plan,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
            comp_rect = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(1)))
                .expect("companion icon")
                .rect;
            b_rect = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(2)))
                .expect("member B icon")
                .rect;
            let face = GhostFace {
                member: TabMember::File(WorkspaceId(1)),
                tab: &tab_a,
                icons: group_view.others[..other_icons_shown(&group_view, &group_plan)]
                    .iter()
                    .map(|(member, tab)| ghost_icon(*member, tab))
                    .collect(),
                plain: group_plan.plain,
                slot: group_plan.slot,
            };
            let _ = &a_file;
            paint_drag_ghost(
                ui.ctx(),
                &layout,
                &face,
                &drag,
                egui::pos2(80.0, 20.0),
                false,
            );
        });
        out.textures_delta.clear();
        assert!(
            comp_rect.right() <= b_rect.left() + 0.01,
            "coupled companion icon must sit ahead of other grouped workspace icons"
        );

        // 3. Dragging a member icon > 20px starts a member drag, like any
        //    other group member.
        let drag_events = |pos: egui::Pos2, pressed: bool| egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        };
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(drag_events(comp_rect.center(), true), |ui| {
            workspace_tab_ui(
                ui,
                &group_view,
                &group_plan,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        let moved = egui::RawInput {
            events: vec![egui::Event::PointerMoved(
                comp_rect.center() + egui::vec2(30.0, 0.0),
            )],
            ..Default::default()
        };
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(moved, |ui| {
            workspace_tab_ui(
                ui,
                &group_view,
                &group_plan,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        assert_eq!(
            frame.drag_started.map(|start| start.source),
            Some(DragSource::Member(TabMember::Workspace(WorkspaceId(1)))),
            "member icon drags like any other group member"
        );
        let mut out = ctx.run_ui(
            drag_events(comp_rect.center() + egui::vec2(30.0, 0.0), false),
            |ui| {
                let mut frame = StripFrame::default();
                workspace_tab_ui(
                    ui,
                    &group_view,
                    &group_plan,
                    &strip,
                    (&focus_cycle, 0),
                    &mut frame,
                );
            },
        );
        out.textures_delta.clear();

        // 4. Enter on the terminal companion icon stores `slot_id` in
        //    `group_refocus_id()` so focus survives `apply_focus_reset`.
        ctx.memory_mut(|m| m.request_focus(group_member_icon_id(WorkspaceId(1))));
        let enter = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(enter, |ui| {
            workspace_tab_ui(
                ui,
                &group_view,
                &group_plan,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        assert_eq!(
            frame.activate_member,
            Some((TabMember::Workspace(WorkspaceId(1)), true))
        );
        assert_eq!(
            ctx.data(|d| d.get_temp::<egui::Id>(group_refocus_id())),
            Some(tab_slot_id(&group_slot))
        );

        // 5. Delete on the focused file tab emits `close_file`, not `close`.
        ctx.memory_mut(|m| m.request_focus(tab_slot_id(&group_slot)));
        let del = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut frame = StripFrame::default();
        let mut out = ctx.run_ui(del, |ui| {
            workspace_tab_ui(
                ui,
                &group_view,
                &group_plan,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
        });
        out.textures_delta.clear();
        assert_eq!(frame.close_file, Some(WorkspaceId(1)));
        assert_eq!(frame.close, None);
    }

    #[test]
    fn collapsed_member_icon_shows_top_right_status_dot_without_growing_width() {
        assert_eq!(most_urgent_status(&[]), None);
        assert_eq!(
            most_urgent_status(&[SessionActivity::Idle]),
            Some(SessionActivity::Idle)
        );
        assert_eq!(
            most_urgent_status(&[SessionActivity::Idle, SessionActivity::Busy]),
            Some(SessionActivity::Busy)
        );
        assert_eq!(
            most_urgent_status(&[
                SessionActivity::Idle,
                SessionActivity::Busy,
                SessionActivity::Attention,
            ]),
            Some(SessionActivity::Attention)
        );

        let ctx = egui::Context::default();
        theme::install(&ctx);
        let layout = Layout::for_window(1280.0, 800.0);

        let make_tab =
            |id: u64,
             label: &str,
             sessions: Vec<SessionActivity>,
             file_member: Option<crate::workbench::FileTabMember>| {
                WorkspaceTabInfo {
                    id: WorkspaceId(id),
                    label: label.to_owned(),
                    path: format!("/{label}"),
                    branch: None,
                    ssh: None,
                    brand: None,
                    sessions,
                    launch_kinds: Vec::new(),
                    file_member,
                }
            };

        // Multi-workspace group: collapsed member B shows Attention dot;
        // width is identical whether B has sessions or not.
        let mut strip_model = crate::tab_strip::TabStrip::default();
        strip_model.open(WorkspaceId(1));
        strip_model.open(WorkspaceId(2));
        strip_model.group(1, 0, Some(TabMember::Workspace(WorkspaceId(1))));
        let group_slot = strip_model.slots()[0].clone();

        let tab_a = make_tab(1, "alpha", Vec::new(), None);
        let tab_b_empty = make_tab(2, "b", Vec::new(), None);
        let tab_b_attention = make_tab(
            2,
            "b",
            vec![SessionActivity::Idle, SessionActivity::Attention],
            None,
        );

        let view_empty = SlotView {
            member_of: None,
            index: 0,
            slot: &group_slot,
            tab: &tab_a,
            others: vec![(TabMember::Workspace(WorkspaceId(2)), &tab_b_empty)],
        };
        let view_attention = SlotView {
            member_of: None,
            index: 0,
            slot: &group_slot,
            tab: &tab_a,
            others: vec![(TabMember::Workspace(WorkspaceId(2)), &tab_b_attention)],
        };
        let plan_empty = SlotPlan::new(&view_empty, &layout, 600.0);
        let plan_attention = SlotPlan::new(&view_attention, &layout, 600.0);
        assert_eq!(plan_empty.width(), plan_attention.width());

        let strip = StripView {
            layout: &layout,
            active_member: Some(TabMember::Workspace(WorkspaceId(1))),
            drag: DragView {
                area: egui::Rect::NOTHING,
                rows: false,
                pointer: None,
                dimmed: None,
                origin: None,
            },
        };
        let focus_cycle = [tab_slot_id(&group_slot)];

        let find_circles = |out: &egui::FullOutput, cell: egui::Rect| {
            let icon_rect = egui::Rect::from_center_size(
                cell.center(),
                egui::Vec2::splat(WORKSPACE_TAB_ICON_SIZE),
            );
            let center = member_status_dot_center(icon_rect);
            out.shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Circle(circle) if (circle.center - center).length() < 0.05 => {
                        Some(*circle)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // No sessions -> no status dot.
        let mut cell_b = egui::Rect::NOTHING;
        let mut out_empty = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut frame = StripFrame::default();
            workspace_tab_ui(
                ui,
                &view_empty,
                &plan_empty,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
            cell_b = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(2)))
                .expect("member B icon")
                .rect;
        });
        out_empty.textures_delta.clear();
        assert!(find_circles(&out_empty, cell_b).is_empty());

        // Attention -> cutout ring + WARNING dot.
        let mut out_att = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut frame = StripFrame::default();
            workspace_tab_ui(
                ui,
                &view_attention,
                &plan_attention,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
            cell_b = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(2)))
                .expect("member B icon")
                .rect;
        });
        out_att.textures_delta.clear();
        let circles = find_circles(&out_att, cell_b);
        assert!(circles.iter().any(|c| {
            (c.radius - (WORKSPACE_TAB_STATUS_DOT_RADIUS + 1.0)).abs() < 0.01
                && c.fill == theme::BG_TAB_SELECTED
        }));
        assert!(circles.iter().any(|c| {
            (c.radius - WORKSPACE_TAB_STATUS_DOT_RADIUS).abs() < 0.01 && c.fill == theme::WARNING
        }));

        // Busy -> ACCENT pulsing dot over BG_TAB_SELECTED cutout.
        let tab_b_busy = make_tab(2, "b", vec![SessionActivity::Busy], None);
        let view_busy = SlotView {
            member_of: None,
            index: 0,
            slot: &group_slot,
            tab: &tab_a,
            others: vec![(TabMember::Workspace(WorkspaceId(2)), &tab_b_busy)],
        };
        let plan_busy = SlotPlan::new(&view_busy, &layout, 600.0);
        let mut busy_alpha = 0;
        let mut out_busy = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut frame = StripFrame::default();
            busy_alpha = workspace_busy_status_alpha(ui.input(|i| i.time));
            workspace_tab_ui(
                ui,
                &view_busy,
                &plan_busy,
                &strip,
                (&focus_cycle, 0),
                &mut frame,
            );
            cell_b = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(2)))
                .expect("member B icon")
                .rect;
        });
        out_busy.textures_delta.clear();
        let circles = find_circles(&out_busy, cell_b);
        assert!(circles.iter().any(|c| {
            (c.radius - (WORKSPACE_TAB_STATUS_DOT_RADIUS + 1.0)).abs() < 0.01
                && c.fill == theme::BG_TAB_SELECTED
        }));
        let [ar, ag, ab, _] = theme::ACCENT.to_srgba_unmultiplied();
        let expected_busy = Color32::from_rgba_unmultiplied(ar, ag, ab, busy_alpha);
        assert!(circles.iter().any(|c| {
            (c.radius - WORKSPACE_TAB_STATUS_DOT_RADIUS).abs() < 0.01 && c.fill == expected_busy
        }));
        assert!(ctx.has_requested_repaint());

        // Drag ghost with collapsed Busy member icon paints its status dot.
        let ghost_drag = TabDrag {
            source: DragSource::Slot(group_slot.key()),
            grab: egui::Vec2::ZERO,
            since: 0.0,
            over: None,
        };
        let mut ghost_alpha = 0;
        let mut out_ghost = ctx.run_ui(egui::RawInput::default(), |ui| {
            ghost_alpha = workspace_busy_status_alpha(ui.input(|i| i.time));
            let face = GhostFace {
                member: TabMember::Workspace(WorkspaceId(1)),
                tab: &tab_a,
                icons: vec![ghost_icon(
                    TabMember::Workspace(WorkspaceId(2)),
                    &tab_b_busy,
                )],
                plain: plan_busy.plain,
                slot: plan_busy.slot,
            };
            paint_drag_ghost(
                ui.ctx(),
                &layout,
                &face,
                &ghost_drag,
                egui::pos2(40.0, 20.0),
                false,
            );
        });
        out_ghost.textures_delta.clear();
        let expected_ghost_busy = Color32::from_rgba_unmultiplied(ar, ag, ab, ghost_alpha);
        assert!(out_ghost.shapes.iter().any(|clipped| matches!(
            &clipped.shape,
            egui::Shape::Circle(c)
                if (c.radius - WORKSPACE_TAB_STATUS_DOT_RADIUS).abs() < 0.01
                    && c.fill == expected_ghost_busy
        )));

        // Companion terminal icon while the file member is focused -> Idle dot.
        let mut file_model = crate::tab_strip::TabStrip::default();
        file_model.open(WorkspaceId(3));
        assert!(file_model.ensure_file_member(WorkspaceId(3)));
        let single_slot = file_model.slots()[0].clone();
        let tab_file = make_tab(
            3,
            "gamma",
            vec![SessionActivity::Idle],
            Some(crate::workbench::FileTabMember {
                label: "main.rs".to_owned(),
                path: "/gamma/main.rs".to_owned(),
                mode: "EDITOR",
                is_diff: false,
                dirty: false,
            }),
        );
        let view_file = SlotView {
            member_of: None,
            index: 0,
            slot: &single_slot,
            tab: &tab_file,
            others: vec![(TabMember::Workspace(WorkspaceId(3)), &tab_file)],
        };
        let plan_file = SlotPlan::new(&view_file, &layout, 600.0);
        let file_cycle = [tab_slot_id(&single_slot)];
        let mut cell_tui = egui::Rect::NOTHING;
        let mut out_file = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut frame = StripFrame::default();
            workspace_tab_ui(
                ui,
                &view_file,
                &plan_file,
                &strip,
                (&file_cycle, 0),
                &mut frame,
            );
            cell_tui = ui
                .ctx()
                .read_response(group_member_icon_id(WorkspaceId(3)))
                .expect("companion TUI icon")
                .rect;
        });
        out_file.textures_delta.clear();
        let circles = find_circles(&out_file, cell_tui);
        assert!(circles.iter().any(|c| {
            (c.radius - (WORKSPACE_TAB_STATUS_DOT_RADIUS + 1.0)).abs() < 0.01
                && c.fill == theme::BG_CLEAR_SOLID
        }));
        assert!(circles.iter().any(|c| {
            (c.radius - WORKSPACE_TAB_STATUS_DOT_RADIUS).abs() < 0.01
                && c.fill == theme::TEXT_TERTIARY
        }));
    }
}
