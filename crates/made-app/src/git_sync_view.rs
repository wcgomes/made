//! The git sync surface of the explorer: the carets and tooltip text of the
//! source-control icon, the strip under the header of the git view, its
//! notices and the fetch control's menu.
//!
//! Nothing here runs git or talks to the coordinator. The workbench hands the
//! pane what the coordinator says ([`SyncTabState`]) and takes what the user
//! asked for ([`SyncRequest`]); the counts come from the status snapshot the
//! explorer already holds. Every animation here is a fade or a turn that ends
//! by itself, except the spin of a manual fetch or a pull: a window that shows
//! the strip and waits runs no frame.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Sense, Ui, UiBuilder,
};
use made_remote::git::SyncInfo;

use crate::git_sync::{
    AutoFetch, RunningOp, StopReason, SyncFailureKind, SyncOp, SyncOutcome, SyncRefusal,
    SyncTabState,
};
use crate::sanitize::sanitize_display;
use crate::theme;
use crate::worktree::GitStatusSnapshot;

/// Height of the strip, and of every control's target.
pub const STRIP_HEIGHT: f32 = 24.0;
/// Horizontal padding of the strip inside the card.
pub const STRIP_PADDING: f32 = 8.0;
/// Painted fill of a control.
const FILL_HEIGHT: f32 = 18.0;
const FILL_RADIUS: u8 = 5;
/// Fade of the hover fill and text.
const FADE_SECONDS: f32 = 0.14;
/// Turn of the fetch glyph on hover.
const TURN_SECONDS: f32 = 0.3;
const TURN_DEGREES: f32 = 45.0;
/// One revolution of the fetch glyph while it spins.
const SPIN_SECONDS: f64 = 0.9;
/// The fetch glyph's box.
const GLYPH_BOX: f32 = 20.0;
/// Move of an arrow on hover.
const NUDGE: f32 = 1.5;
const ARROW: f32 = 8.0;
const TEXT_SIZE: f32 = 10.5;
const DISABLED_OPACITY: f32 = 0.45;
const MENU_WIDTH: f32 = 176.0;
const MENU_ROW: f32 = 24.0;
/// Lines of git's message a notice shows.
const NOTICE_LINES: usize = 3;

/// What an operation says while it runs past the bound of a request to the
/// server: the connection is alive, git is still working, and the result
/// comes when it ends.
pub const STILL_RUNNING: &str = "Still running on the server. The result will appear when it ends.";
pub const QUESTION: &str = "Fetch automatically every 5 minutes?";
pub const CREDENTIALS_LINE: &str =
    "Made cannot ask for credentials. Run the command in the terminal.";
const NO_SYNC_REMOTE_PUBLISH: &str =
    "Several remotes and none is origin. Publish from the terminal.";
const NO_SYNC_REMOTE_FETCH: &str = "Several remotes and none is origin. Fetch from the terminal.";
const FOREIGN_UPSTREAM: &str = "Upstream is not a named remote. Sync from the terminal.";

/// What the user asked of the sync coordinator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncRequest {
    /// Run a sync operation.
    Op(SyncOp),
    /// The user's choice of automatic fetch, from the question or the menu.
    Choose(AutoFetch),
    /// Remove the question without a choice.
    DismissQuestion,
    /// Remove the error notice.
    DismissResult,
}

/// The ids of the sync controls of one explorer.
#[derive(Debug, Clone, Copy)]
pub struct SyncIds {
    scope: Id,
}

impl SyncIds {
    /// Ids under the explorer's scope.
    pub fn new(scope: Id) -> Self {
        Self { scope }
    }

    /// The pull control.
    pub fn pull(&self) -> Id {
        self.scope.with("sync-pull")
    }

    /// The push control.
    pub fn push(&self) -> Id {
        self.scope.with("sync-push")
    }

    /// The publish control.
    pub fn publish(&self) -> Id {
        self.scope.with("sync-publish")
    }

    /// The fetch control.
    pub fn fetch(&self) -> Id {
        self.scope.with("sync-fetch")
    }

    /// The close control of the notice, error or question.
    pub fn dismiss(&self) -> Id {
        self.scope.with("sync-dismiss")
    }

    /// `Turn on` of the question.
    pub fn turn_on(&self) -> Id {
        self.scope.with("sync-turn-on")
    }

    /// `Not now` of the question.
    pub fn not_now(&self) -> Id {
        self.scope.with("sync-not-now")
    }

    /// The row the strip occupies.
    pub fn strip(&self) -> Id {
        self.scope.with("sync-strip")
    }

    /// The `Fetch automatically` item of the fetch control's menu.
    pub fn menu_item(&self) -> Id {
        self.scope.with("sync-menu-item")
    }

    fn menu(&self) -> Id {
        self.scope.with("sync-menu")
    }
}

// ---- carets and tooltip ------------------------------------------------------

/// The commits ahead and behind of a present upstream: `None` without a
/// current branch, without an upstream that exists, or with a foreign one.
fn comparison(info: Option<&SyncInfo>) -> Option<(u32, u32)> {
    let info = info?;
    (info.branch.is_some() && info.upstream_present && info.foreign_upstream.is_none())
        .then_some((info.ahead, info.behind))
}

/// The carets of the source-control icon for `status`.
pub(crate) fn carets(status: Option<&GitStatusSnapshot>) -> theme::SyncCarets {
    carets_of(status.and_then(|status| status.sync.as_ref()))
}

/// The carets of the source-control icon for the counts `info`.
pub(crate) fn carets_of(info: Option<&SyncInfo>) -> theme::SyncCarets {
    let (ahead, behind) = comparison(info).unwrap_or_default();
    theme::SyncCarets {
        up: ahead > 0,
        down: behind > 0,
    }
}

/// The sync parts the tooltip of the source-control icon adds after the
/// sections: `{ahead} to push` and `{behind} to pull`, zero counts omitted.
pub(crate) fn tooltip_parts(status: &GitStatusSnapshot) -> Vec<String> {
    tooltip_parts_of(status.sync.as_ref())
}

/// [`tooltip_parts`] for the counts `info`.
pub(crate) fn tooltip_parts_of(info: Option<&SyncInfo>) -> Vec<String> {
    let (ahead, behind) = comparison(info).unwrap_or_default();
    let mut parts = Vec::new();
    if ahead > 0 {
        parts.push(format!("{ahead} to push"));
    }
    if behind > 0 {
        parts.push(format!("{behind} to pull"));
    }
    parts
}

// ---- what the strip shows ------------------------------------------------------

/// A count as the strip writes it.
fn count_text(count: u32) -> String {
    if count > 999 {
        "999+".to_owned()
    } else {
        count.to_string()
    }
}

fn commits(count: u32) -> String {
    if count == 1 {
        "1 commit".to_owned()
    } else {
        format!("{count} commits")
    }
}

/// The row's left side: counts, the up-to-date text, or publish, with the
/// right side's name.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    /// Pull and push, with their counts.
    Counts { ahead: u32, behind: u32 },
    /// `Up to date`.
    UpToDate,
    /// `Publish` of the branch, to `remote` (`None` when it is ambiguous).
    Publish {
        branch: String,
        remote: Option<String>,
    },
    /// The count read failed: only the name and the fetch control remain.
    Hidden,
    /// The server's helper predates sync: pull and push as words, disabled.
    Unsupported,
}

/// What a control looks like and says.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ControlView {
    enabled: bool,
    tooltip: String,
}

/// Everything the strip paints.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StripView {
    body: Body,
    pull: ControlView,
    push: ControlView,
    publish: ControlView,
    /// The upstream's name, the foreign value or the last known upstream,
    /// right before the fetch control (`None` when it is not known).
    upstream: Option<String>,
    /// The operation this tab runs, whose control shows it.
    running: Option<RunningOp>,
    fetch: FetchView,
}

#[derive(Debug, Clone, PartialEq)]
struct FetchView {
    /// The control reacts.
    enabled: bool,
    /// Spinning: a manual fetch or the fetch part of a pull.
    spinning: bool,
    tooltip: String,
    /// The menu item is checked.
    checked: bool,
    /// The menu item is enabled.
    item_enabled: bool,
}

/// The notice under the strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Notice {
    /// A failed or refused operation: git's message or Made's reason.
    Error { message: String, credentials: bool },
    /// The automatic fetch question.
    Question,
}

/// What the explorer card paints of sync.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SyncCardView {
    strip: StripView,
    notice: Option<Notice>,
}

/// What the strip is built from.
pub(crate) struct StripInputs<'a> {
    /// The counts of the current status, `None` when the read failed.
    pub info: Option<&'a SyncInfo>,
    /// The counts the last successful read of this root gave.
    pub last: Option<&'a SyncInfo>,
    /// The tab's branch, from the head.
    pub branch: Option<&'a str>,
    pub state: &'a SyncTabState,
    /// A manual operation, branch write or discard of another tab of the
    /// repository runs.
    pub busy_elsewhere: bool,
    /// A branch write or a discard of this tab runs.
    pub writes_running: bool,
    /// Time since `state` was handed over.
    pub age: Duration,
}

impl SyncCardView {
    /// The strip and its notice, or `None` when the strip is not shown: no
    /// repository, no current branch, no remote.
    pub(crate) fn new(inputs: &StripInputs<'_>) -> Option<Self> {
        let StripInputs { state, .. } = inputs;
        if !state.known {
            return None;
        }
        if !state.supported {
            return inputs.branch.map(|_| Self::unsupported(state));
        }
        let (info, hidden) = match (inputs.info, inputs.last, inputs.branch) {
            (Some(info), _, _) => (info, false),
            (None, Some(last), Some(branch)) if last.branch.as_deref() == Some(branch) => {
                (last, true)
            }
            _ => return None,
        };
        let branch = info.branch.clone()?;
        if info.remote_count == 0 {
            return None;
        }
        let foreign = info.foreign_upstream.clone();
        let other_busy = state.running.is_some() || inputs.busy_elsewhere || inputs.writes_running;
        let body = if hidden {
            Body::Hidden
        } else if foreign.is_some() || !info.upstream_present {
            Body::Publish {
                branch: branch.clone(),
                remote: info.sync_remote.clone(),
            }
        } else if info.ahead == 0 && info.behind == 0 {
            Body::UpToDate
        } else {
            Body::Counts {
                ahead: info.ahead,
                behind: info.behind,
            }
        };
        let upstream = foreign.clone().or_else(|| {
            info.upstream
                .clone()
                .filter(|_| info.upstream_present || hidden)
        });
        let upstream_name = info.upstream.clone().unwrap_or_default();
        let sync_remote = info.sync_remote.clone();
        let ambiguous = sync_remote.is_none() && foreign.is_none();
        let (ahead, behind) = (info.ahead, info.behind);
        let pull = ControlView {
            enabled: !other_busy && foreign.is_none() && behind > 0,
            tooltip: if foreign.is_some() {
                FOREIGN_UPSTREAM.to_owned()
            } else if behind == 0 {
                "Nothing to pull".to_owned()
            } else {
                format!("Pull {} from {upstream_name}", commits(behind))
            },
        };
        let push = ControlView {
            enabled: !other_busy && foreign.is_none() && ahead > 0,
            tooltip: if foreign.is_some() {
                FOREIGN_UPSTREAM.to_owned()
            } else if ahead == 0 {
                "Nothing to push".to_owned()
            } else {
                format!("Push {} to {upstream_name}", commits(ahead))
            },
        };
        let publish = ControlView {
            enabled: !other_busy && foreign.is_none() && sync_remote.is_some(),
            tooltip: if foreign.is_some() {
                FOREIGN_UPSTREAM.to_owned()
            } else if ambiguous {
                NO_SYNC_REMOTE_PUBLISH.to_owned()
            } else {
                format!(
                    "Publish {branch} to {}",
                    sync_remote.clone().unwrap_or_default()
                )
            },
        };
        let still = state.still_running.then(|| STILL_RUNNING.to_owned());
        let pull = still_tooltip(pull, &still, state, |op| matches!(op, SyncOp::Pull));
        let push = still_tooltip(push, &still, state, |op| matches!(op, SyncOp::Push));
        let publish = still_tooltip(publish, &still, state, |op| {
            matches!(op, SyncOp::Publish { .. })
        });
        let usable = foreign.is_none() && sync_remote.is_some();
        // The glyph turns while a fetch runs: a manual one, or the fetch part
        // of a pull. A pull that waits for the automatic fetch of the
        // repository turns nothing. The merge step that follows the fetch
        // part is not told apart: neither the executor nor the protocol
        // reports where a pull is.
        let spinning = state.running.as_ref().is_some_and(|running| {
            !running.waiting && matches!(running.op, SyncOp::Fetch | SyncOp::Pull)
        });
        let fetch_tooltip = if let (Some(still), true) = (
            still.as_ref(),
            state
                .running
                .as_ref()
                .is_some_and(|running| running.op == SyncOp::Fetch),
        ) {
            still.clone()
        } else if foreign.is_some() {
            FOREIGN_UPSTREAM.to_owned()
        } else if ambiguous {
            NO_SYNC_REMOTE_FETCH.to_owned()
        } else if state.automatic_running && state.running.is_none() {
            "Fetching…".to_owned()
        } else {
            fetch_tooltip(state, inputs.age)
        };
        let fetch = FetchView {
            enabled: usable && !other_busy,
            spinning,
            tooltip: fetch_tooltip,
            checked: state.choice == AutoFetch::On,
            item_enabled: state.can_automatic,
        };
        let notice = match state.last_result.as_ref() {
            Some((_, outcome)) => error_notice(outcome),
            None => None,
        }
        .or_else(|| state.question.then_some(Notice::Question));
        Some(Self {
            strip: StripView {
                body,
                pull,
                push,
                publish,
                upstream,
                running: state.running.clone(),
                fetch,
            },
            notice,
        })
    }
}

impl SyncCardView {
    /// The strip of a tab whose server helper cannot sync: every control
    /// disabled, each saying why in words that name no program, no counts and
    /// no menu item to turn automatic fetch on. The menu item shows the choice
    /// stored for the repository, and cannot change it.
    fn unsupported(state: &SyncTabState) -> Self {
        let control = || ControlView {
            enabled: false,
            tooltip: crate::remote_workspace::NEEDS_UPDATED_HELPER.to_owned(),
        };
        Self {
            strip: StripView {
                body: Body::Unsupported,
                pull: control(),
                push: control(),
                publish: control(),
                upstream: None,
                running: None,
                fetch: FetchView {
                    enabled: false,
                    spinning: false,
                    tooltip: crate::remote_workspace::NEEDS_UPDATED_HELPER.to_owned(),
                    checked: state.choice == AutoFetch::On,
                    item_enabled: false,
                },
            },
            notice: None,
        }
    }
}

/// `control` with the still-running words when it is the operation that runs.
fn still_tooltip(
    control: ControlView,
    still: &Option<String>,
    state: &SyncTabState,
    is: fn(&SyncOp) -> bool,
) -> ControlView {
    match (still, state.running.as_ref()) {
        (Some(words), Some(running)) if is(&running.op) => ControlView {
            tooltip: words.clone(),
            ..control
        },
        _ => control,
    }
}

fn fetch_tooltip(state: &SyncTabState, age: Duration) -> String {
    let first = match state.last_fetched_ago {
        Some(ago) => format!("Fetch · last fetched {}", relative(ago + age)),
        None => "Fetch · never fetched".to_owned(),
    };
    let second = if let Some(stopped) = state.stopped {
        let why = match stopped {
            StopReason::Credentials => "Made cannot ask for credentials",
            StopReason::Refused => "refused for this repository",
        };
        Some(match state.automatic_failure.as_deref() {
            Some(message) => format!("Automatic fetch stopped: {why} ({})", one_line(message)),
            None => format!("Automatic fetch stopped: {why}"),
        })
    } else if state.choice != AutoFetch::On {
        Some("Automatic fetch off".to_owned())
    } else {
        state
            .automatic_failure
            .as_deref()
            .map(|message| format!("Automatic fetch failed: {}", one_line(message)))
    };
    match second {
        Some(second) => format!("{first}\n{second}"),
        None => first,
    }
}

fn one_line(message: &str) -> String {
    let clean = sanitize_display(message, 160);
    clean.lines().next().unwrap_or_default().to_owned()
}

/// How long ago, in words.
fn relative(ago: Duration) -> String {
    let minutes = ago.as_secs() / 60;
    match minutes {
        0 => "just now".to_owned(),
        1 => "1 minute ago".to_owned(),
        2..=59 => format!("{minutes} minutes ago"),
        60..=119 => "1 hour ago".to_owned(),
        _ => format!("{} hours ago", minutes / 60),
    }
}

/// The notice for how a manual operation ended; none for a success.
fn error_notice(outcome: &SyncOutcome) -> Option<Notice> {
    match outcome {
        SyncOutcome::Done => None,
        SyncOutcome::Failed { kind, message } => {
            let clean = sanitize_display(message, 600);
            Some(Notice::Error {
                message: if clean.trim().is_empty() {
                    "Git did not finish.".to_owned()
                } else {
                    clean
                },
                credentials: *kind == SyncFailureKind::Credential,
            })
        }
        SyncOutcome::Refused(refusal) => Some(Notice::Error {
            message: refusal_text(*refusal).to_owned(),
            credentials: false,
        }),
    }
}

/// Made's reason for a refusal. Only `NoRemote` says there is no remote.
fn refusal_text(refusal: SyncRefusal) -> &'static str {
    match refusal {
        SyncRefusal::Hooks => {
            "The hooks this repository's configuration defines could not be turned off, so Made did not start git. Run the command in the terminal."
        }
        SyncRefusal::NoRemote => "This repository has no remote.",
        SyncRefusal::AmbiguousRemote => {
            "Several remotes and none is origin. Sync from the terminal."
        }
        SyncRefusal::InvalidName => {
            "A branch or remote name in the git configuration is not valid. Sync from the terminal."
        }
        SyncRefusal::ForeignUpstream => FOREIGN_UPSTREAM,
        SyncRefusal::NoUpstream => {
            "The current branch has no upstream to sync with. Publish it first."
        }
        SyncRefusal::Mirror => {
            "The remote is configured as a mirror, which Made does not push to. Push from the terminal."
        }
        SyncRefusal::NotSyncRemote => {
            "That is not the remote Made syncs this branch with. Sync from the terminal."
        }
    }
}

// ---- state kept by the pane --------------------------------------------------

/// What the explorer keeps of sync between frames.
#[derive(Default)]
pub(crate) struct SyncUi {
    state: Option<(SyncTabState, bool, Instant)>,
    /// The counts the last successful status read of `last_root` gave.
    last: Option<(std::path::PathBuf, SyncInfo)>,
    requests: Vec<SyncRequest>,
    menu: Option<Menu>,
}

struct Menu {
    at: Pos2,
    opened_frame: u64,
    focus_pending: bool,
}

/// Where a frame found the fetch control's menu asked for.
#[derive(Debug)]
pub(crate) struct MenuOpen {
    pub at: Pos2,
}

impl SyncUi {
    pub(crate) fn set_state(&mut self, state: SyncTabState, busy_elsewhere: bool) {
        self.state = Some((state, busy_elsewhere, Instant::now()));
    }

    pub(crate) fn take_requests(&mut self) -> Vec<SyncRequest> {
        std::mem::take(&mut self.requests)
    }

    pub(crate) fn push(&mut self, request: SyncRequest) {
        self.requests.push(request);
    }

    /// The card's view of sync for this frame.
    pub(crate) fn card_view(
        &mut self,
        root: Option<&std::path::Path>,
        status: Option<&GitStatusSnapshot>,
        branch: Option<&str>,
        writes_running: bool,
    ) -> Option<SyncCardView> {
        let status = status?;
        self.card_view_of(root, status.sync.as_ref(), branch, writes_running)
    }

    /// [`Self::card_view`] for a status read that gave the counts `info`
    /// (none when their read failed or the helper cannot read them). The
    /// caller has a status: without one nothing is shown.
    pub(crate) fn card_view_of(
        &mut self,
        root: Option<&std::path::Path>,
        info: Option<&SyncInfo>,
        branch: Option<&str>,
        writes_running: bool,
    ) -> Option<SyncCardView> {
        let (state, busy_elsewhere, since) = self.state.as_ref()?;
        if let (Some(root), Some(info)) = (root, info) {
            if self.last.as_ref().map(|(at, last)| (at.as_path(), last)) != Some((root, info)) {
                self.last = Some((root.to_path_buf(), info.clone()));
            }
        }
        let last = self
            .last
            .as_ref()
            .filter(|(at, _)| Some(at.as_path()) == root)
            .map(|(_, last)| last);
        SyncCardView::new(&StripInputs {
            info,
            last,
            branch,
            state,
            busy_elsewhere: *busy_elsewhere,
            writes_running,
            age: since.elapsed(),
        })
    }

    pub(crate) fn open_menu(&mut self, open: MenuOpen) {
        self.menu = Some(Menu {
            at: open.at,
            opened_frame: 0,
            focus_pending: true,
        });
    }

    pub(crate) fn close_menu(&mut self) {
        self.menu = None;
    }

    /// Paint the fetch control's menu, if open, and ask for what is chosen.
    pub(crate) fn menu_ui(&mut self, ctx: &egui::Context, ids: &SyncIds, card: &SyncCardView) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        let checked = card.strip.fetch.checked;
        let enabled = card.strip.fetch.item_enabled;
        let frame_nr = ctx.cumulative_frame_nr();
        let opened_frame = if menu.opened_frame == 0 {
            menu.opened_frame = frame_nr;
            frame_nr
        } else {
            menu.opened_frame
        };
        let mut chosen = false;
        let mut close = false;
        let focus_pending = menu.focus_pending;
        let item = ids.menu_item();
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                close = true;
            }
        });
        let area = egui::Area::new(ids.menu())
            .order(egui::Order::Foreground)
            .fixed_pos(menu.at)
            .constrain(true)
            .show(ctx, |ui| {
                theme::floating_frame()
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(MENU_WIDTH);
                        chosen = menu_item_ui(ui, item, checked, enabled, focus_pending);
                    });
            });
        if focus_pending && ctx.memory(|memory| memory.has_focus(item)) {
            menu.focus_pending = false;
        }
        // A press outside the menu, other than the one that opened it, closes
        // it and still reaches whatever is under the pointer.
        let outside = ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| !area.response.rect.contains(pos))
        });
        if outside && frame_nr > opened_frame {
            close = true;
        }
        if chosen {
            self.requests.push(SyncRequest::Choose(if checked {
                AutoFetch::Off
            } else {
                AutoFetch::On
            }));
            self.menu = None;
        } else if close {
            self.menu = None;
        }
    }
}

/// The one checkable item of the fetch control's menu.
fn menu_item_ui(ui: &mut Ui, id: Id, checked: bool, enabled: bool, focus: bool) -> bool {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), MENU_ROW), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    if focus {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    let selected = response.hovered() || response.has_focus();
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::BG_HOVER);
    }
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let color = if !enabled {
        theme::TEXT_TERTIARY
    } else if selected {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    if checked {
        theme::paint_icon(
            ui.painter(),
            Rect::from_center_size(
                egui::pos2(rect.left() + 14.0, rect.center().y),
                egui::vec2(14.0, 14.0),
            ),
            theme::IconGlyph::Check,
            color,
        );
    }
    ui.painter().text(
        egui::pos2(rect.left() + 28.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Fetch automatically",
        FontId::proportional(12.5),
        color,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::MenuItemCheckBox,
            enabled,
            checked,
            "Fetch automatically",
        )
    });
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    enabled && (response.clicked() || keyboard)
}

// ---- painting ----------------------------------------------------------------

/// What the card's painting found of the strip.
#[derive(Default)]
pub(crate) struct StripResult {
    pub requests: Vec<SyncRequest>,
    pub menu: Option<MenuOpen>,
}

fn dim(color: Color32, enabled: bool) -> Color32 {
    if enabled {
        color
    } else {
        color.gamma_multiply(DISABLED_OPACITY)
    }
}

/// How much of the hover treatment a control shows, 0 to 1, fading over
/// [`FADE_SECONDS`]. Ends in no frame once it reaches its target.
fn fade(ctx: &egui::Context, id: Id, on: bool) -> f32 {
    ctx.animate_bool_with_time(id.with("fade"), on, FADE_SECONDS)
}

/// What a label-style control shows.
struct Label<'a> {
    id: Id,
    name: &'a str,
    /// An arrow before the text, pointing this way (`true` is down).
    arrow: Option<bool>,
    /// The part of the text in `TEXT_SECONDARY`, then the words.
    number: Option<String>,
    words: String,
    words_color: Color32,
    enabled: bool,
    /// The running text: a spinner replaces the arrow, this the text.
    running: Option<&'a str>,
    tooltip: Option<String>,
}

fn label_job(
    number: Option<&str>,
    words: &str,
    number_color: Color32,
    words_color: Color32,
) -> egui::text::LayoutJob {
    let font = FontId::proportional(TEXT_SIZE);
    let mut job = egui::text::LayoutJob::default();
    if let Some(number) = number {
        job.append(
            number,
            0.0,
            egui::TextFormat::simple(font.clone(), number_color),
        );
    }
    job.append(words, 0.0, egui::TextFormat::simple(font, words_color));
    job
}

/// Paint one label-style control starting at `left` in `row`, and return its
/// target and whether it was activated.
fn label_control(
    ui: &mut Ui,
    row: Rect,
    left: f32,
    clip_right: f32,
    gap: Color32,
    spec: Label<'_>,
) -> (Rect, bool) {
    let running = spec.running.is_some();
    let words = spec
        .running
        .map_or_else(|| spec.words.clone(), str::to_owned);
    let number = if running { None } else { spec.number.clone() };
    let measured = ui
        .painter()
        .layout_job(label_job(
            number.as_deref(),
            &words,
            theme::TEXT_SECONDARY,
            theme::TEXT_SECONDARY,
        ))
        .size()
        .x;
    let lead = if spec.arrow.is_some() || running {
        ARROW + 4.0
    } else {
        0.0
    };
    let width = (6.0 + lead + measured + 6.0).max(24.0);
    let target = Rect::from_min_size(egui::pos2(left, row.top()), egui::vec2(width, STRIP_HEIGHT));
    let sense = if spec.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let painter = ui.painter().with_clip_rect(Rect::from_min_max(
        row.min,
        egui::pos2(clip_right.max(row.left()), row.bottom()),
    ));
    let mut response = ui.interact(target, spec.id, sense);
    let hot = spec.enabled && (response.hovered() || response.has_focus());
    let t = fade(ui.ctx(), spec.id, hot);
    let fill_rect =
        Rect::from_center_size(target.center(), egui::vec2(target.width(), FILL_HEIGHT));
    if t > 0.0 {
        painter.rect_filled(
            fill_rect,
            CornerRadius::same(FILL_RADIUS),
            theme::BG_HOVER.gamma_multiply(t),
        );
    }
    // The control that runs shows itself in full, though it takes no click.
    let shown = spec.enabled || running;
    let mix = |rest: Color32| dim(rest.lerp_to_gamma(theme::TEXT_PRIMARY, t), shown);
    let text_left = target.left() + 6.0 + lead;
    if running {
        egui::Spinner::new()
            .size(9.0)
            .color(theme::ACCENT)
            .paint_at(
                ui,
                Rect::from_center_size(
                    egui::pos2(target.left() + 6.0 + ARROW / 2.0, target.center().y),
                    egui::vec2(9.0, 9.0),
                ),
            );
    } else if let Some(down) = spec.arrow {
        let shift = if down { NUDGE } else { -NUDGE } * t;
        let origin = egui::pos2(target.left() + 6.0, target.center().y - ARROW / 2.0 + shift);
        let at = |x: f32, y: f32| origin + egui::vec2(x, y);
        let points = if down {
            vec![at(4.0, 7.0), at(0.8, 2.0), at(7.2, 2.0)]
        } else {
            vec![at(4.0, 1.0), at(7.2, 6.0), at(0.8, 6.0)]
        };
        painter.add(egui::Shape::convex_polygon(
            points,
            mix(theme::TEXT_TERTIARY),
            egui::Stroke::NONE,
        ));
    }
    let number_color = mix(theme::TEXT_SECONDARY);
    let galley = painter.layout_job(label_job(
        number.as_deref(),
        &words,
        number_color,
        if running {
            number_color
        } else {
            mix(spec.words_color)
        },
    ));
    painter.galley(
        egui::pos2(text_left, target.center().y - galley.size().y / 2.0),
        galley,
        number_color,
    );
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if spec.enabled && response.has_focus() {
        theme::paint_focus_ring(ui, fill_rect, CornerRadius::same(FILL_RADIUS), gap);
    }
    if let Some(tooltip) = spec.tooltip {
        response = response.on_hover_text(tooltip);
    }
    let name = spec.name;
    let enabled = spec.enabled;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let keyboard = spec.enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    (target, spec.enabled && (response.clicked() || keyboard))
}

/// The fetch control: the refresh glyph in a 20-point box in a 24 × 24 target
/// at the right end of `row`.
fn fetch_control(
    ui: &mut Ui,
    row: Rect,
    id: Id,
    view: &FetchView,
    gap: Color32,
    result: &mut StripResult,
) {
    let target = Rect::from_min_size(
        egui::pos2(row.right() - STRIP_HEIGHT, row.top()),
        egui::vec2(STRIP_HEIGHT, STRIP_HEIGHT),
    );
    // Always a click target: the context menu is there while the control is
    // disabled, and its keys need a focusable control.
    let mut response = ui.interact(target, id, Sense::click());
    let hot = view.enabled && (response.hovered() || response.has_focus());
    let t = fade(ui.ctx(), id, hot);
    let turn = ui
        .ctx()
        .animate_bool_with_time(id.with("turn"), hot, TURN_SECONDS);
    let fill_rect = Rect::from_center_size(target.center(), egui::vec2(FILL_HEIGHT, FILL_HEIGHT));
    if t > 0.0 {
        ui.painter().rect_filled(
            fill_rect,
            CornerRadius::same(FILL_RADIUS),
            theme::BG_HOVER.gamma_multiply(t),
        );
    }
    let angle = if view.spinning {
        // A manual fetch or a pull: turn continuously until it ends.
        ui.ctx().request_repaint();
        let phase = ui.input(|input| input.time) % SPIN_SECONDS;
        (phase / SPIN_SECONDS) as f32 * std::f32::consts::TAU
    } else {
        (TURN_DEGREES * turn).to_radians()
    };
    let rest = theme::inactive_icon_color().lerp_to_gamma(theme::TEXT_PRIMARY, t);
    let color = if view.enabled || view.spinning {
        rest
    } else {
        dim(rest, false)
    };
    theme::paint_refresh_glyph(ui.painter(), target.center(), GLYPH_BOX, angle, color);
    if hot {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        theme::paint_focus_ring(ui, fill_rect, CornerRadius::same(FILL_RADIUS), gap);
    }
    response = response.on_hover_text(view.tooltip.clone());
    let enabled = view.enabled;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Fetch"));
    let menu_key = response.has_focus()
        && ui.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key { key: egui::Key::F10, pressed: true, modifiers, .. }
                        if modifiers.shift
                ) || matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Menu,
                        pressed: true,
                        ..
                    }
                )
            })
        });
    if response.secondary_clicked() {
        let at = response
            .interact_pointer_pos()
            .unwrap_or(target.left_bottom());
        result.menu = Some(MenuOpen { at });
    } else if menu_key {
        result.menu = Some(MenuOpen {
            at: target.left_bottom(),
        });
    }
    let keyboard = view.enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    if view.enabled && (response.clicked() || keyboard) {
        result.requests.push(SyncRequest::Op(SyncOp::Fetch));
    }
}

/// Paint the strip in `row`, the 24-point row under the header.
pub(crate) fn strip_ui(
    ui: &mut Ui,
    row: Rect,
    card: &SyncCardView,
    ids: &SyncIds,
    gap: Color32,
) -> StripResult {
    let view = &card.strip;
    let mut result = StripResult::default();
    // The row itself: no fill, and a separator below.
    ui.interact(row, ids.strip(), Sense::hover());
    ui.painter().rect_filled(
        Rect::from_min_size(
            egui::pos2(row.left(), row.bottom() - 1.0),
            egui::vec2(row.width(), 1.0),
        ),
        CornerRadius::ZERO,
        theme::BORDER.gamma_multiply(0.7),
    );
    // The fetch control is created last, so the keyboard reaches it after
    // the others; its place is known from the row.
    let limit = row.right() - STRIP_HEIGHT - 2.0;
    let mut left = row.left();
    let running_text = |op: &SyncOp| match op {
        SyncOp::Pull => "Pulling…",
        SyncOp::Push => "Pushing…",
        SyncOp::Publish { .. } => "Publishing…",
        SyncOp::Fetch => "",
    };
    let running = |which: fn(&SyncOp) -> bool| {
        view.running
            .as_ref()
            .filter(|running| which(&running.op))
            .map(|running| running_text(&running.op))
    };
    let mut name_left = None;
    match &view.body {
        Body::Counts { ahead, behind } => {
            let (rect, activated) = label_control(
                ui,
                row,
                left,
                limit,
                gap,
                Label {
                    id: ids.pull(),
                    name: "Pull",
                    arrow: Some(true),
                    number: Some(count_text(*behind)),
                    words: " to pull".to_owned(),
                    words_color: theme::TEXT_TERTIARY,
                    enabled: view.pull.enabled,
                    running: running(|op| matches!(op, SyncOp::Pull)),
                    tooltip: Some(view.pull.tooltip.clone()),
                },
            );
            if activated {
                result.requests.push(SyncRequest::Op(SyncOp::Pull));
            }
            left = rect.right() + 2.0;
            let (rect, activated) = label_control(
                ui,
                row,
                left,
                limit,
                gap,
                Label {
                    id: ids.push(),
                    name: "Push",
                    arrow: Some(false),
                    number: Some(count_text(*ahead)),
                    words: " to push".to_owned(),
                    words_color: theme::TEXT_TERTIARY,
                    enabled: view.push.enabled,
                    running: running(|op| matches!(op, SyncOp::Push)),
                    tooltip: Some(view.push.tooltip.clone()),
                },
            );
            if activated {
                result.requests.push(SyncRequest::Op(SyncOp::Push));
            }
            left = rect.right() + 2.0;
        }
        Body::UpToDate => {
            let galley = ui.painter().layout_no_wrap(
                "Up to date".to_owned(),
                FontId::proportional(TEXT_SIZE),
                theme::TEXT_TERTIARY,
            );
            let width = galley.size().x;
            ui.painter().galley(
                egui::pos2(left + 6.0, row.center().y - galley.size().y / 2.0),
                galley,
                theme::TEXT_TERTIARY,
            );
            left += 6.0 + width + 6.0;
        }
        Body::Publish { remote, .. } => {
            let (rect, activated) = label_control(
                ui,
                row,
                left,
                limit,
                gap,
                Label {
                    id: ids.publish(),
                    name: "Publish",
                    arrow: Some(false),
                    number: None,
                    words: "Publish".to_owned(),
                    words_color: theme::TEXT_SECONDARY,
                    enabled: view.publish.enabled,
                    running: running(|op| matches!(op, SyncOp::Publish { .. })),
                    tooltip: Some(view.publish.tooltip.clone()),
                },
            );
            if activated {
                if let Some(remote) = remote {
                    result.requests.push(SyncRequest::Op(SyncOp::Publish {
                        remote: remote.clone(),
                    }));
                }
            }
            left = rect.right() + 2.0;
            // The remote it publishes to follows, then the fetch control.
            if view.upstream.is_none() {
                name_left = remote.clone().map(|name| (name, true));
            }
        }
        Body::Hidden => {}
        Body::Unsupported => {
            for (id, name, arrow, control) in [
                (ids.pull(), "Pull", true, &view.pull),
                (ids.push(), "Push", false, &view.push),
            ] {
                let (rect, _) = label_control(
                    ui,
                    row,
                    left,
                    limit,
                    gap,
                    Label {
                        id,
                        name,
                        arrow: Some(arrow),
                        number: None,
                        words: name.to_owned(),
                        words_color: theme::TEXT_TERTIARY,
                        enabled: false,
                        running: None,
                        tooltip: Some(control.tooltip.clone()),
                    },
                );
                left = rect.right() + 2.0;
            }
        }
    }
    // The name before the fetch control: right-aligned, clipped with an
    // ellipsis before the control, never pushing it out.
    let name = view
        .upstream
        .clone()
        .map(|name| (name, false))
        .or(name_left);
    if let Some((name, follows)) = name {
        let font = FontId::monospace(TEXT_SIZE);
        let natural = ui
            .painter()
            .layout_no_wrap(name.clone(), font.clone(), theme::TEXT_TERTIARY)
            .size()
            .x;
        let start = left + 4.0;
        let room = (limit - start).max(0.0);
        if room >= 8.0 {
            let x = if follows || natural >= room {
                start
            } else {
                limit - natural
            };
            let galley = ui.painter().layout_job(theme::ellipsized_job(
                name,
                font,
                theme::TEXT_TERTIARY,
                room,
            ));
            ui.painter().galley(
                egui::pos2(x, row.center().y - galley.size().y / 2.0),
                galley,
                theme::TEXT_TERTIARY,
            );
        }
    }
    fetch_control(ui, row, ids.fetch(), &view.fetch, gap, &mut result);
    result
}

/// What a notice found.
#[derive(Default)]
pub(crate) struct NoticeResult {
    pub requests: Vec<SyncRequest>,
}

/// The notice: an error under the strip, or the automatic fetch question, in
/// the same place and layout. The close control comes last in keyboard order.
pub(crate) fn notice_ui(ui: &mut Ui, notice: &Notice, ids: &SyncIds, gap: Color32) -> NoticeResult {
    let mut result = NoticeResult::default();
    let width = ui.available_width();
    let (tint, tone, text_color) = match notice {
        Notice::Error { .. } => (theme::ERROR_TINT, theme::ERROR, theme::ERROR),
        Notice::Question => (theme::INFO_TINT, theme::INFO, theme::TEXT_PRIMARY),
    };
    let close = STRIP_HEIGHT;
    let text_width = (width - 10.0 - close - 6.0).max(40.0);
    let font = FontId::proportional(TEXT_SIZE);
    let wrapped = |text: &str, rows: usize, color: Color32| {
        let mut job =
            egui::text::LayoutJob::simple(text.to_owned(), font.clone(), color, text_width);
        job.wrap.max_rows = rows;
        job.wrap.break_anywhere = true;
        ui.painter().layout_job(job)
    };
    let (message, extra) = match notice {
        Notice::Error {
            message,
            credentials,
        } => (
            wrapped(message, NOTICE_LINES, text_color),
            credentials.then(|| wrapped(CREDENTIALS_LINE, 2, text_color)),
        ),
        Notice::Question => (wrapped(QUESTION, 2, text_color), None),
    };
    let text_height = message.size().y + extra.as_ref().map_or(0.0, |extra| extra.size().y + 2.0);
    let first_row = (text_height + 8.0).max(close);
    let buttons = matches!(notice, Notice::Question);
    let height = first_row + if buttons { STRIP_HEIGHT } else { 0.0 } + 2.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(4), tint);
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height())),
        CornerRadius::same(2),
        tone,
    );
    let top = rect.top() + (first_row - text_height) / 2.0;
    let message_height = message.size().y;
    ui.painter()
        .galley(egui::pos2(rect.left() + 10.0, top), message, text_color);
    if let Some(extra) = extra {
        ui.painter().galley(
            egui::pos2(rect.left() + 10.0, top + message_height + 2.0),
            extra,
            text_color,
        );
    }
    if buttons {
        let row = Rect::from_min_size(
            egui::pos2(rect.left() + 4.0, rect.top() + first_row),
            egui::vec2(rect.width() - 8.0, STRIP_HEIGHT),
        );
        let mut left = row.left();
        for (id, name, choice) in [
            (ids.turn_on(), "Turn on", AutoFetch::On),
            (ids.not_now(), "Not now", AutoFetch::Off),
        ] {
            let (target, activated) = label_control(
                ui,
                row,
                left,
                row.right(),
                gap,
                Label {
                    id,
                    name,
                    arrow: None,
                    number: None,
                    words: name.to_owned(),
                    words_color: theme::TEXT_SECONDARY,
                    enabled: true,
                    running: None,
                    tooltip: None,
                },
            );
            if activated {
                result.requests.push(SyncRequest::Choose(choice));
            }
            left = target.right() + 2.0;
        }
    }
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
        ids.dismiss(),
        theme::IconGlyph::Close,
        "Dismiss",
        false,
        close,
        tint,
    );
    if dismiss.activated {
        result.requests.push(match notice {
            Notice::Error { .. } => SyncRequest::DismissResult,
            Notice::Question => SyncRequest::DismissQuestion,
        });
    }
    ui.add_space(4.0);
    let _ = gap;
    result
}

impl SyncCardView {
    /// The notice under the strip, if any.
    pub(crate) fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_sync::AutoFetch;

    fn state(supported: bool) -> SyncTabState {
        SyncTabState {
            known: true,
            choice: AutoFetch::On,
            question: false,
            stopped: None,
            running: None,
            automatic_running: false,
            can_automatic: false,
            last_fetched_ago: None,
            automatic_failure: None,
            last_result: None,
            counts: None,
            supported,
            still_running: false,
            store_error: None,
        }
    }

    /// `Older companion without sync support`: every control is disabled and
    /// says why in words that name no program; there are no counts, no
    /// carets, no notice, and the fetch menu item is disabled and unchecked.
    #[test]
    fn the_strip_of_a_helper_that_cannot_sync_is_disabled_and_says_why() {
        let state = state(false);
        let info = SyncInfo {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            upstream_present: true,
            ahead: 4,
            behind: 5,
            sync_remote: Some("origin".into()),
            remote_count: 1,
            ..SyncInfo::default()
        };
        // Counts a stale helper still sent are not shown either.
        let card = SyncCardView::new(&StripInputs {
            info: Some(&info),
            last: Some(&info),
            branch: Some("main"),
            state: &state,
            busy_elsewhere: false,
            writes_running: false,
            age: Duration::ZERO,
        })
        .expect("the strip is shown for a branch");
        let strip = &card.strip;
        let reason = crate::remote_workspace::NEEDS_UPDATED_HELPER;
        assert_eq!(reason, "This needs the updated server helper.");
        assert_eq!(strip.body, Body::Unsupported);
        for control in [&strip.pull, &strip.push, &strip.publish] {
            assert!(!control.enabled);
            assert_eq!(control.tooltip, reason);
        }
        assert!(!strip.fetch.enabled && !strip.fetch.item_enabled);
        // The item shows the choice stored for the repository, whatever it is.
        assert!(strip.fetch.checked, "automatic fetch was turned on");
        let mut off = state.clone();
        off.choice = AutoFetch::Off;
        let card = SyncCardView::new(&StripInputs {
            info: None,
            last: None,
            branch: Some("main"),
            state: &off,
            busy_elsewhere: false,
            writes_running: false,
            age: Duration::ZERO,
        })
        .expect("the strip is shown for a branch");
        assert!(!card.strip.fetch.checked && !card.strip.fetch.item_enabled);
        assert_eq!(strip.fetch.tooltip, reason);
        assert!(!strip.fetch.spinning && strip.running.is_none());
        assert_eq!(strip.upstream, None, "no counts, no upstream");
        assert!(card.notice().is_none());
        for text in [reason, &strip.fetch.tooltip] {
            for program in ["git", "ssh", "helper program"] {
                assert!(!text.to_lowercase().contains(program), "{text}");
            }
        }
        // Without a branch there is nothing to show at all.
        assert!(SyncCardView::new(&StripInputs {
            info: None,
            last: None,
            branch: None,
            state: &state,
            busy_elsewhere: false,
            writes_running: false,
            age: Duration::ZERO,
        })
        .is_none());
    }
}
