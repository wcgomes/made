//! Terminal pane view: grid rendering, input, selection, copy/paste, title,
//! focus reporting, mouse reporting, and IME (Phase 1, tasks 1.16-1.17).
//!
//! This module owns no VT parsing and no OS-specific code. Output arrives from
//! `PtyProcess`, is parsed by `TerminalCore`, and is drawn by the dedicated
//! [`crate::render::GridRenderer`]. Every key, mouse, paste, focus, and IME byte
//! is encoded by `made_terminal::InputEncoder`.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Event, Key, Rect, Sense, Ui, Vec2};
use made_platform::{
    save_clipboard_image_png, ClipboardImage, ExitStatus, ImeComposition, ImeEvent, Platform,
    PtySize,
};
use made_terminal::{
    InputEncoder, Key as TerminalKey, Modifiers as TerminalModifiers, MouseButton, MouseEvent,
    MouseEventKind, MouseMode, PtyError, PtyOptions, PtyProcess, ResumeReport, ResumeToken,
    TerminalCore, TerminalDamage, TerminalSize, TerminalSnapshot, TerminalTransport,
    RESUME_TOKEN_ENV,
};

use crate::diagnostics::{DiagnosticLog, LogLevel};
use crate::grid_gpu::{
    paint_callback, CursorPaint, GridCallback, GridGeometry, GridShared, PaneEvictions, PaneId,
    RecordParams, RecordStore,
};
use crate::metrics::Metrics;
use crate::render::{
    cursor_blink_on, cursor_blink_repaint_after, cursor_painted, terminal_content_layout,
    CellMetrics, CellPoint, GridPalette, GridRenderer, PaintOptions, SelectionRange,
    TerminalContentLayout, SCROLLBAR_WIDTH, TERMINAL_PADDING,
};
use crate::tui::TerminalTarget;

/// Maximum PTY events drained per frame.
const MAX_PTY_EVENTS_PER_FRAME: usize = 1024;

/// Maximum PTY bytes parsed per frame. Input and rendering always take priority
/// over a burst of background output.
const MAX_PTY_BYTES_PER_FRAME: usize = 4 * 1024 * 1024;

/// How long the output of a visible terminal may be parsed in one frame. It
/// leaves the rest of the frame's 14 ms to input and rendering.
const VISIBLE_PUMP_BUDGET: std::time::Duration = std::time::Duration::from_millis(7);

/// What the coalesced drain of a terminal nobody sees may take: it is not
/// painted, and it runs once per [`crate::wake::HIDDEN_COALESCE`], so it takes
/// more than a frame's share. A time budget keeps that frame short for the
/// tab that is shown.
const MAX_HIDDEN_PTY_EVENTS_PER_DRAIN: usize = 8192;
const MAX_HIDDEN_PTY_BYTES_PER_DRAIN: usize = 4 * 1024 * 1024;
const HIDDEN_PUMP_BUDGET: std::time::Duration = std::time::Duration::from_millis(12);

/// What a hidden terminal takes in the frames between those drains: next to
/// nothing, so that several busy tabs do not lengthen every frame of the one
/// that is shown.
const HIDDEN_FRAME_BYTES: usize = 32 * 1024;
const HIDDEN_FRAME_BUDGET: std::time::Duration = std::time::Duration::from_millis(1);

/// A coalesced drain counts as due this much before its window ends, so the
/// frame asked for at the window's end (or a wake that was coalesced with it
/// just before the last drain) finds it due instead of running another.
const HIDDEN_DUE_SLACK: std::time::Duration = std::time::Duration::from_millis(10);

/// Maximum scrollback lines retained by the terminal core.
const SCROLLBACK_LINES: usize = 10_000;

/// One paste may not exceed 1 MiB.
const MAX_PASTE_BYTES: usize = 1024 * 1024;

/// Maximum application-side pending input before new input is refused.
const MAX_PENDING_INPUT_BYTES: usize = 4 * 1024 * 1024;

/// One retry batch. The PTY adapter atomically enqueues whole chunks.
const INPUT_RETRY_BATCH: usize = 16 * 1024;

/// Longest visible-input suffix searched for in a painted terminal row.
///
/// A short suffix fits on one row even when the user typed a long command or
/// pasted a block, so damage-row matching stays cheap and reliable.
const INPUT_ECHO_MAX_CHARS: usize = 16;

/// Input with no painted echo is not measurable forever. This matches the
/// previous stuck-input timeout and keeps the marker bounded.
const INPUT_ECHO_TIMEOUT: Duration = Duration::from_millis(500);

/// User input waiting for its echo to be painted.
#[derive(Debug, Clone)]
struct InputEcho {
    started_at: Instant,
    text: String,
}

impl InputEcho {
    fn new(started_at: Instant, text: String) -> Self {
        Self { started_at, text }
    }

    fn is_measurable(&self) -> bool {
        // A single character can already be present in unrelated output, so it
        // cannot prove that the input echo was painted. Longer text is stable
        // under normal interactive echo and paste. Control-only input carries
        // no searchable echo and is therefore not measured.
        self.text.chars().count() >= 2
    }
}

#[derive(Debug, Default)]
struct PendingInput {
    bytes: VecDeque<u8>,
}

impl PendingInput {
    fn enqueue(&mut self, bytes: &[u8]) -> bool {
        if self.bytes.len().saturating_add(bytes.len()) > MAX_PENDING_INPUT_BYTES {
            return false;
        }
        self.bytes.extend(bytes);
        true
    }

    fn front_batch(&mut self) -> &[u8] {
        let contiguous = self.bytes.make_contiguous();
        &contiguous[..contiguous.len().min(INPUT_RETRY_BATCH)]
    }

    fn consume(&mut self, count: usize) {
        self.bytes.drain(..count.min(self.bytes.len()));
    }

    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.bytes.len()
    }

    fn clear(&mut self) {
        self.bytes.clear();
    }
}

/// Leaves the alternate screen and resets the input and display modes a
/// full-screen program may leave set when it exits. The companion applies the
/// same reset when it starts a remote shell in a pane.
const LEAVE_PROGRAM_MODES: &[u8] = made_remote::supervisor::LEAVE_PROGRAM_MODES;

/// The exit banner's action of a remote pane whose SSH transport is connected:
/// it names no program, for any program ended.
pub const OPEN_SHELL_LABEL: &str = "Open shell";
/// Tooltip of [`OPEN_SHELL_LABEL`].
pub const OPEN_SHELL_TOOLTIP: &str = "Start a shell on the server in this pane";

/// Longest wait for output a finished child printed before its exit was
/// reported.
const EXIT_OUTPUT_DRAIN: Duration = Duration::from_millis(100);

/// Initial grid used before the first layout pass.
pub const DEFAULT_ROWS: usize = 36;
/// Initial grid used before the first layout pass.
pub const DEFAULT_COLS: usize = 120;

/// Events produced by the terminal view for the workbench to act on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalUiOutput {
    /// The user asked to relaunch the shell.
    pub restart_requested: bool,
    /// The pane wrote input to the child this frame.
    pub input_sent: bool,
    /// A short, safe notice for the status area.
    pub notice: Option<String>,
    /// F6 requested moving keyboard focus out of the terminal to workspace chrome.
    pub focus_exit_requested: bool,
    /// The user Cmd+clicked (Ctrl+clicked off macOS) a link: its untrusted
    /// URL, for the pane's confirmation card.
    pub link_activated: Option<String>,
}

/// One running terminal pane.
pub struct TerminalPane {
    core: TerminalCore,
    /// The viewport snapshot the renderer reads, updated in place each frame.
    /// It belongs to `core`: a replaced core starts from an empty one.
    snapshot: TerminalSnapshot,
    pty: Option<PtyProcess>,
    /// Remote attachment. Local panes leave this empty and keep `pty`.
    remote_transport: Option<Box<dyn TerminalTransport>>,
    /// Reject input until a remote resnapshot has been applied, or until a new
    /// Open is attached. Output may still be fed.
    input_paused: bool,
    remote_image_paste: bool,
    pending_image_png: Option<Vec<u8>>,
    remote_image_hint_shown: bool,
    /// The host decided a clean exit of this remote child is not answered by
    /// a replacement shell or by closing the tab, so the exit banner shows.
    exit_banner_forced: bool,
    /// The child was handed over to be ended: the pane only shows what is on
    /// it until another view takes its place.
    still: bool,
    /// Why the host could not start a shell after this remote child ended.
    open_shell_failure: Option<String>,
    options: PtyOptions,
    /// Program this pane runs; names the exit overlay and restart copy.
    target: TerminalTarget,
    encoder: InputEncoder,
    renderer: GridRenderer,
    font_size: f32,
    title: Option<String>,
    cwd: Option<PathBuf>,
    exit: Option<ExitStatus>,
    monitor_error: Option<String>,
    read_error: Option<String>,
    eof: bool,
    focused: bool,
    blink_epoch: Instant,
    selecting: bool,
    selection: Option<SelectionRange>,
    /// Cell where the current local-selection press began, before it is committed.
    selection_anchor: Option<CellPoint>,
    mouse_button_down: Option<MouseButton>,
    /// Buttons pressed over this grid and not yet released. A release with no
    /// press here belongs to another widget's drag and is ignored.
    presses_here: u8,
    /// A press opened a link; its release is not the program's either.
    link_press: bool,
    /// Fractional wheel travel waiting to reach a whole scrollback line.
    local_scroll_remainder: f32,
    /// Fractional wheel travel waiting to reach one reported wheel step.
    report_scroll_remainder: f32,
    ime: ImeComposition,
    ime_preedit: String,
    input_echo: Option<InputEcho>,
    recent_typed_text: String,
    cwd_changed_at: Option<Instant>,
    /// OSC 7 report count already handed to [`TerminalPane::take_cwd_report`].
    cwd_reports_seen: u64,
    /// Shared OSC 7501 event buffer so multiple integrations can observe
    /// every event via independent cursors without starving each other.
    protocol_log: std::collections::VecDeque<(u64, made_terminal::ProtocolEvent)>,
    protocol_seq: u64,
    /// Whether user input containing a line break was written since the last
    /// [`TerminalPane::take_input_submitted`].
    input_submitted: bool,
    /// When that last happened; stays for every reader.
    input_submitted_at: Option<Instant>,
    /// When the program last took any input of the user.
    input_at: Option<Instant>,
    pending_input: PendingInput,
    input_notice: Option<String>,
    /// Whether keys refused while input is closed leave a notice. A silent
    /// reconnection turns it off for the time it runs.
    input_notices: bool,
    /// OSC 52 store taken from a core replaced by a resnapshot before
    /// [`TerminalPane::apply_clipboard_store`] ran.
    carried_clipboard_store: Option<String>,
    focus_on_next_frame: bool,
    wrote_input: bool,
    palette: GridPalette,
    visible: bool,
    focus_id: Option<egui::Id>,
    reset_focus: bool,
    grid_paint_count: u64,
    last_grid_paint_visible: bool,
    /// What drawing the grid through the GPU callback keeps for this pane.
    gpu: GpuGrid,
    output_bytes: u64,
    /// The last pump stopped at its per-frame cap with output left.
    backlog: bool,
    /// Nobody sees this terminal: its pump drains more once per coalescing
    /// window.
    hidden: bool,
    /// When the last coalesced drain of the hidden terminal began.
    last_hidden_drain: Option<Instant>,
    /// Called by the child's reader and monitor threads after queueing
    /// output or an exit; kept to install on a replacement child.
    wake: Option<made_terminal::Wake>,
    /// Area drawn over the terminal (the URL dialog) whose pointer input the
    /// terminal must not take.
    pointer_exclusion: Option<Rect>,
}

/// A pane's side of the GPU grid renderer: the id its GPU state is filed
/// under, the records built for its rows, and the list it reports its closing
/// to.
struct GpuGrid {
    id: PaneId,
    store: Arc<RecordStore>,
    /// Set by the first frame drawn through the callback; the pane pushes its
    /// id here when it is dropped so the GPU frees its buffers.
    evictions: Option<PaneEvictions>,
}

impl GpuGrid {
    fn new() -> Self {
        Self {
            id: PaneId::next(),
            store: Arc::new(RecordStore::new()),
            evictions: None,
        }
    }
}

impl Drop for TerminalPane {
    fn drop(&mut self) {
        if let Some(evictions) = &self.gpu.evictions {
            evictions.push(self.gpu.id);
        }
    }
}

impl std::fmt::Debug for TerminalPane {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TerminalPane")
            .field("pid", &self.pid())
            .field("size", &self.core.size())
            .field("running", &self.is_running())
            .field("exit", &self.exit)
            .field("monitor_error", &self.monitor_error)
            .finish_non_exhaustive()
    }
}

/// Only the explicit, pane-scoped launch value can authenticate a report.
fn launch_resume_token(options: &PtyOptions) -> Option<ResumeToken> {
    if options
        .env_remove
        .iter()
        .any(|name| name == RESUME_TOKEN_ENV)
    {
        return None;
    }
    let (_, token) = options
        .env
        .iter()
        .rev()
        .find(|(name, _)| name == RESUME_TOKEN_ENV)?;
    ResumeToken::from_env_value(token.to_str()?)
}

impl TerminalPane {
    /// Spawn a shell for `options` and size the terminal core to match.
    pub fn spawn(platform: &dyn Platform, options: PtyOptions) -> Result<Self, PtyError> {
        let size = TerminalSize {
            rows: usize::from(options.size.rows.max(1)),
            cols: usize::from(options.size.cols.max(2)),
        };
        let pty = PtyProcess::spawn(platform, options.clone())?;
        let mut core = TerminalCore::with_size(size, SCROLLBACK_LINES);
        core.set_resume_token(launch_resume_token(&options));
        let encoder = InputEncoder::new(core.input_modes());
        let mut pane = Self {
            core,
            snapshot: TerminalSnapshot::default(),
            pty: Some(pty),
            remote_transport: None,
            input_paused: false,
            remote_image_paste: false,
            pending_image_png: None,
            remote_image_hint_shown: false,
            exit_banner_forced: false,
            still: false,
            open_shell_failure: None,
            options,
            target: TerminalTarget::Shell,
            encoder,
            renderer: GridRenderer::new(CellMetrics::default()),
            font_size: crate::render::DEFAULT_FONT_SIZE,
            title: None,
            cwd: None,
            exit: None,
            monitor_error: None,
            read_error: None,
            eof: false,
            focused: false,
            blink_epoch: Instant::now(),
            selecting: false,
            selection: None,
            selection_anchor: None,
            mouse_button_down: None,
            presses_here: 0,
            link_press: false,
            local_scroll_remainder: 0.0,
            report_scroll_remainder: 0.0,
            ime: ImeComposition::new(),
            ime_preedit: String::new(),
            input_echo: None,
            recent_typed_text: String::new(),
            cwd_changed_at: None,
            cwd_reports_seen: 0,
            protocol_log: std::collections::VecDeque::new(),
            protocol_seq: 0,
            input_submitted: false,
            input_submitted_at: None,
            input_at: None,
            pending_input: PendingInput::default(),
            input_notice: None,
            input_notices: true,
            carried_clipboard_store: None,
            focus_on_next_frame: false,
            wrote_input: false,
            palette: crate::theme::terminal_palette(),
            visible: true,
            focus_id: None,
            reset_focus: false,
            grid_paint_count: 0,
            last_grid_paint_visible: false,
            gpu: GpuGrid::new(),
            output_bytes: 0,
            backlog: false,
            hidden: false,
            last_hidden_drain: None,
            wake: None,
            pointer_exclusion: None,
        };
        pane.encoder.set_modes(pane.core.input_modes());
        pane.core.clear_selection();
        Ok(pane)
    }

    /// A remote pane with no host PTY. Input stays paused until the session is
    /// attached and, for reattach, until the resnapshot is fed.
    pub fn open_remote(target: TerminalTarget, rows: u16, cols: u16) -> Self {
        let options = PtyOptions::new(std::path::PathBuf::new()).with_size(PtySize {
            rows: rows.max(1),
            cols: cols.max(2),
        });
        let size = TerminalSize {
            rows: usize::from(options.size.rows),
            cols: usize::from(options.size.cols),
        };
        let core = TerminalCore::with_size(size, SCROLLBACK_LINES);
        let encoder = InputEncoder::new(core.input_modes());
        let mut pane = Self {
            core,
            snapshot: TerminalSnapshot::default(),
            pty: None,
            remote_transport: None,
            input_paused: true,
            remote_image_paste: true,
            pending_image_png: None,
            remote_image_hint_shown: false,
            exit_banner_forced: false,
            still: false,
            open_shell_failure: None,
            options,
            target,
            encoder,
            renderer: GridRenderer::new(CellMetrics::default()),
            font_size: crate::render::DEFAULT_FONT_SIZE,
            title: None,
            cwd: None,
            exit: None,
            monitor_error: None,
            read_error: None,
            eof: false,
            focused: false,
            blink_epoch: Instant::now(),
            selecting: false,
            selection: None,
            selection_anchor: None,
            mouse_button_down: None,
            presses_here: 0,
            link_press: false,
            local_scroll_remainder: 0.0,
            report_scroll_remainder: 0.0,
            ime: ImeComposition::new(),
            ime_preedit: String::new(),
            input_echo: None,
            recent_typed_text: String::new(),
            cwd_changed_at: None,
            cwd_reports_seen: 0,
            protocol_log: std::collections::VecDeque::new(),
            protocol_seq: 0,
            input_submitted: false,
            input_submitted_at: None,
            input_at: None,
            pending_input: PendingInput::default(),
            input_notice: None,
            input_notices: true,
            carried_clipboard_store: None,
            focus_on_next_frame: false,
            wrote_input: false,
            palette: crate::theme::terminal_palette(),
            visible: true,
            focus_id: None,
            reset_focus: false,
            grid_paint_count: 0,
            last_grid_paint_visible: false,
            gpu: GpuGrid::new(),
            output_bytes: 0,
            backlog: false,
            hidden: false,
            last_hidden_drain: None,
            wake: None,
            pointer_exclusion: None,
        };
        pane.encoder.set_modes(pane.core.input_modes());
        pane
    }

    /// Attach the remote transport. Does not replay queued input.
    pub fn attach_remote_transport(&mut self, transport: Box<dyn TerminalTransport>) {
        self.pending_input.clear();
        self.remote_transport = Some(transport);
        self.remote_image_paste = true;
    }

    /// Append remote output without resetting the grid. Used after the first
    /// resnapshot burst. Does not accept input.
    pub fn feed_remote_output(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.core.feed(bytes);
        self.output_bytes = self.output_bytes.saturating_add(bytes.len() as u64);
        self.encoder.set_modes(self.core.input_modes());
        self.note_cwd_after_feed();
    }

    /// Reset the grid and feed only the supervisor resnapshot. Input stays
    /// paused until [`Self::resume_input`].
    pub fn apply_resnapshot(&mut self, bytes: &[u8]) {
        let size = self.core.size();
        if let Some(text) = self.core.take_clipboard_store() {
            self.carried_clipboard_store = Some(text);
        }
        self.core = TerminalCore::with_size(size, SCROLLBACK_LINES);
        self.replaced_core();
        if !bytes.is_empty() {
            self.core.feed(bytes);
            self.output_bytes = self.output_bytes.saturating_add(bytes.len() as u64);
        }
        self.pending_input.clear();
        self.encoder.set_modes(self.core.input_modes());
        self.note_cwd_after_feed();
        self.input_paused = true;
    }

    /// Drop what was kept for the previous core. Row ids restart in a new
    /// core, so the kept snapshot and the renderer's rows must not outlive it.
    fn replaced_core(&mut self) {
        self.snapshot = TerminalSnapshot::default();
        self.renderer.invalidate_all();
    }

    pub fn resume_input(&mut self) {
        self.input_paused = false;
    }

    /// Close input while the session is reconnected. The screen stays as it
    /// is: nothing queued is kept, and later keys, pastes and focus reports
    /// are refused before they reach the lost transport.
    pub fn pause_input(&mut self) {
        self.input_paused = true;
        self.pending_input.clear();
        self.pending_image_png = None;
    }

    pub fn input_paused(&self) -> bool {
        self.input_paused
    }

    /// Whether a notice about refused input waits to be shown.
    #[cfg(test)]
    pub fn has_input_notice(&self) -> bool {
        self.input_notice.is_some()
    }

    /// Whether keys refused while input is closed leave a notice.
    pub fn set_input_notices(&mut self, on: bool) {
        self.input_notices = on;
    }

    pub fn take_pending_image(&mut self) -> Option<Vec<u8>> {
        self.pending_image_png.take()
    }

    pub fn finish_remote_image_paste(&mut self, path: &str, log: &mut DiagnosticLog) -> bool {
        if path.is_empty() || path.as_bytes().contains(&0) {
            self.fail_remote_image_paste();
            return false;
        }
        let wrote = self.write_paste(path, log);
        if wrote && !self.remote_image_hint_shown {
            self.remote_image_hint_shown = true;
            self.input_notice =
                Some("Image uploaded to the server; its file path was pasted.".to_owned());
        }
        wrote
    }

    pub fn fail_remote_image_paste(&mut self) {
        self.pending_image_png = None;
        self.input_notice = Some("Clipboard image was not pasted. Nothing was sent.".to_owned());
    }

    /// Name the program this pane runs in its exit overlay and restart copy.
    pub fn with_target(mut self, target: TerminalTarget) -> Self {
        self.target = target;
        self
    }

    /// Drain authenticated session-selection reports from this pane.
    pub(crate) fn take_resume_reports(&mut self) -> Vec<ResumeReport> {
        self.core.take_resume_reports()
    }

    /// Current child process id.
    pub fn pid(&self) -> Option<u32> {
        self.pty.as_ref().and_then(PtyProcess::pid)
    }

    /// Whether the child is known to be running.
    pub fn is_running(&self) -> bool {
        if self.remote_transport.is_some() {
            return !self.eof && self.exit.is_none() && self.monitor_error.is_none();
        }
        self.pty
            .as_ref()
            .map(|pty| pty.is_running())
            .unwrap_or(false)
    }

    /// Whether the shell of a local terminal runs a command that has the
    /// terminal.
    pub fn runs_command(&self) -> bool {
        self.pty.as_ref().is_some_and(|pty| pty.runs_command())
    }

    /// Whether a child exists at all.
    pub fn has_child(&self) -> bool {
        self.pty.is_some() || self.remote_transport.is_some()
    }

    /// Current terminal grid size.
    pub fn size(&self) -> TerminalSize {
        self.core.size()
    }

    /// PTY options used for relaunch. Environment values are never printed.
    pub fn options(&self) -> &PtyOptions {
        &self.options
    }

    /// Current terminal title (untrusted display text).
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Whether the child is currently using the VT alternate screen.
    pub fn alternate_screen(&self) -> bool {
        self.core.alternate_screen()
    }

    /// Shell working directory reported by OSC 7, when available.
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// How long until a folder the shell changed to while a command runs counts
    /// as its folder; the next [`Self::pump`] then takes it. `None` while a
    /// pump would not: the child ended, or output is left to read first.
    pub fn cwd_settles_in(&self) -> Option<Duration> {
        let ended =
            self.exit.is_some() || self.monitor_error.is_some() || self.read_error.is_some();
        if ended || self.backlog || self.input_paused {
            return None;
        }
        self.core
            .cwd_settles_at()
            .map(|due| due.saturating_duration_since(Instant::now()))
    }

    /// Take a changed cwd together with the instant the report was parsed.
    ///
    /// The timestamp is captured when the PTY pump consumes the OSC 7 report,
    /// not when the workbench later happens to service its tick. Carrying it
    /// with the value keeps cwd-to-explorer latency honest under output load.
    pub fn take_cwd_change(&mut self) -> Option<(PathBuf, Instant)> {
        let reported_at = self.cwd_changed_at.take()?;
        self.cwd.clone().map(|cwd| (cwd, reported_at))
    }

    /// Whether an OSC 7 report arrived since the last call, including one that
    /// repeats the current directory. The launch-local shell integration sends
    /// one each time the shell is back at its prompt.
    pub fn take_cwd_report(&mut self) -> bool {
        let count = self.core.cwd_report_count();
        std::mem::replace(&mut self.cwd_reports_seen, count) != count
    }

    /// Whether user input containing a line break (Enter, or a paste with a
    /// newline) was written since the last call. Taking it clears it, so it
    /// has a single consumer.
    pub fn take_input_submitted(&mut self) -> bool {
        std::mem::take(&mut self.input_submitted)
    }

    /// When the program last took any input of the user.
    pub(crate) fn input_at(&self) -> Option<Instant> {
        self.input_at
    }

    /// When user input containing a line break was last written.
    pub fn input_submitted_at(&self) -> Option<Instant> {
        self.input_submitted_at
    }

    /// Take the Program Status Protocol events received since the last call.
    pub fn take_protocol_events(&mut self) -> Vec<made_terminal::ProtocolEvent> {
        self.core.take_protocol_events()
    }

    /// Drain new Program Status Protocol events from the core into the shared
    /// bounded ring and return every event after `cursor`, advancing `cursor`.
    pub fn protocol_events_since(&mut self, cursor: &mut u64) -> Vec<made_terminal::ProtocolEvent> {
        for event in self.core.take_protocol_events() {
            self.protocol_seq = self.protocol_seq.saturating_add(1);
            if self.protocol_log.len() >= 256 {
                self.protocol_log.pop_front();
            }
            self.protocol_log.push_back((self.protocol_seq, event));
        }
        if *cursor > self.protocol_seq {
            *cursor = 0;
        }
        let events = self
            .protocol_log
            .iter()
            .filter(|(seq, _)| *seq > *cursor)
            .map(|(_, event)| event.clone())
            .collect();
        *cursor = self.protocol_seq;
        events
    }

    /// Drop the status events received so far, taken from the core or not, so
    /// a reset tab integration (for example after a remote transport
    /// disconnect) never replays pre-loss status. Keeps `protocol_seq` monotonic so surviving cursors stay ahead.
    pub fn clear_protocol_log(&mut self) {
        self.core.take_protocol_events();
        self.protocol_log.clear();
    }

    /// Shell cwd support and fallback reason for Diagnostics.
    pub fn shell_cwd_capability(&self) -> Option<&made_platform::ShellCwdCapability> {
        self.pty.as_ref().map(PtyProcess::shell_cwd_capability)
    }

    /// App-owned bootstrap location, if this shell uses one.
    pub fn bootstrap_directory(&self) -> Option<&Path> {
        self.pty.as_ref().and_then(PtyProcess::bootstrap_directory)
    }

    /// Actual grid paints, excluding hidden runtime polling.
    pub fn grid_paint_count(&self) -> u64 {
        self.grid_paint_count
    }

    /// The text of the grid's rows as the last grid paint drew them, one line
    /// per row. The grid paints its glyphs as tessellated meshes, so a frame's
    /// shapes do not carry this text.
    pub fn painted_text(&self) -> String {
        self.renderer.text()
    }

    /// Whether the most recent actual grid paint happened while the pane was
    /// visible. Surface transitions inside one pass (for example File ->
    /// preview after the terminal was painted) must not be counted as hidden
    /// work.
    pub fn last_grid_paint_visible(&self) -> bool {
        self.last_grid_paint_visible
    }
    /// Output consumed through the bounded PTY pump.
    pub fn output_bytes(&self) -> u64 {
        self.output_bytes
    }
    /// Last scoped focus identity allocated by the visible UI.
    pub fn focus_id(&self) -> Option<egui::Id> {
        self.focus_id
    }
    /// Set, each frame before [`TerminalPane::ui`], the area overlaid on the
    /// terminal whose pointer presses, releases, moves and scrolls the
    /// terminal must ignore.
    pub fn set_pointer_exclusion(&mut self, rect: Option<Rect>) {
        self.pointer_exclusion = rect;
    }

    /// Whether the visible terminal currently owns keyboard/IME input.
    pub fn is_focused(&self) -> bool {
        self.focused
    }

    /// Reset UI-only focus, drag and composition on visibility transitions.
    pub fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.reset_focus = true;
        self.focus_on_next_frame = visible;
        self.selecting = false;
        self.selection_anchor = None;
        self.mouse_button_down = None;
        self.presses_here = 0;
        self.link_press = false;
        self.ime.reset();
        self.ime_preedit.clear();
    }

    /// Apply focus-out even when the terminal is not being painted.
    pub fn sync_visibility(&mut self, ctx: &egui::Context, log: &mut DiagnosticLog) {
        if !std::mem::take(&mut self.reset_focus) {
            return;
        }
        if let Some(id) = self.focus_id {
            ctx.memory_mut(|memory| memory.surrender_focus(id));
        }
        if self.focused {
            self.focused = false;
            let bytes = self.encoder.encode_focus(false);
            self.write(&bytes, log);
        }
    }

    /// Last child exit status.
    pub fn exit_status(&self) -> Option<&ExitStatus> {
        self.exit.as_ref()
    }

    /// Whether the child exited with status 0 and neither its output nor its
    /// monitor failed. A signal, a non-zero code or an output closed without
    /// a status is not a clean exit.
    pub fn exited_cleanly(&self) -> bool {
        self.monitor_error.is_none()
            && self.read_error.is_none()
            && self.exit.as_ref().is_some_and(ExitStatus::success)
    }

    /// Monitor-thread failure, distinct from a normal exit.
    pub fn monitor_error(&self) -> Option<&str> {
        self.monitor_error.as_deref()
    }

    /// Report a one-line shell state for the status area.
    pub fn shell_status_label(&self) -> String {
        if let Some(error) = self.pty.as_ref().and_then(PtyProcess::writer_error) {
            return format!("terminal input failed: {error}");
        }
        if let Some(error) = &self.monitor_error {
            return format!("shell monitor failed: {error}");
        }
        if let Some(error) = &self.read_error {
            return format!("shell output failed: {error}");
        }
        if let Some(exit) = &self.exit {
            return format!("shell exited ({exit})");
        }
        if self.eof {
            return "shell output closed".to_owned();
        }
        if self.has_child() {
            return "shell running".to_owned();
        }
        "shell not running".to_owned()
    }

    /// Capture a cwd change immediately after the PTY chunk that carried the
    /// OSC 7 report is parsed. The workbench carries this timestamp through to
    /// the first painted explorer frame.
    fn note_cwd_after_feed(&mut self) {
        let cwd = self.core.cwd().map(Path::to_path_buf);
        if cwd != self.cwd {
            self.cwd_changed_at = Some(Instant::now());
            self.cwd = cwd;
        }
    }

    /// Have the child's output and exit wake the window: `wake` runs on the
    /// child's own threads right after each event is queued. Kept for a
    /// child that replaces this one.
    pub fn set_wake(&mut self, wake: made_terminal::Wake) {
        if let Some(pty) = self.pty.as_mut() {
            pty.set_wake(wake.clone());
        }
        self.wake = Some(wake);
    }

    /// Whether [`Self::set_wake`] was called.
    pub fn has_wake(&self) -> bool {
        self.wake.is_some()
    }

    /// Say whether nobody sees this terminal, which lets one pump per
    /// [`crate::wake::HIDDEN_COALESCE`] drain more.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    /// How long until the hidden terminal's next coalesced drain is due:
    /// when a frame should come for a backlog the last pump left.
    pub fn hidden_drain_due_in(&self) -> Duration {
        self.last_hidden_drain.map_or(Duration::ZERO, |at| {
            (at + crate::wake::HIDDEN_COALESCE)
                .saturating_duration_since(Instant::now())
                .saturating_sub(HIDDEN_DUE_SLACK)
        })
    }

    /// Whether the last [`Self::pump`] stopped at its per-frame cap, so more
    /// output may be queued and nothing will announce it.
    pub fn has_backlog(&self) -> bool {
        self.backlog
    }

    /// Drain PTY output into the terminal core. Returns whether anything that
    /// affects rendering changed.
    pub fn pump(&mut self, log: &mut DiagnosticLog) -> bool {
        self.backlog = false;
        if self.exit.is_some() || self.monitor_error.is_some() || self.read_error.is_some() {
            if !self.pending_input.is_empty() {
                self.pending_input.clear();
                self.input_notice =
                    Some("Shell is no longer running; input was not sent.".to_owned());
            }
            return false;
        }
        // A remote pane is paused until its resnapshot completes. Those frames
        // belong to the snapshot gate, which resets the grid for the first one
        // and finds the completing `done` frame; draining them here would paint
        // them as live output and leave the gate waiting forever.
        if self.remote_transport.is_some() && self.input_paused {
            return false;
        }
        self.flush_pending_input(log);
        let mut rendered = false;
        let mut bytes = 0_usize;
        let mut events = 0_usize;

        // A hidden terminal takes its larger drain once per coalescing
        // window, not on every frame the window runs for other reasons.
        let started = Instant::now();
        let coalesced = self.hidden && self.hidden_drain_due_in() == Duration::ZERO;
        let (max_events, max_bytes, budget) = if coalesced {
            self.last_hidden_drain = Some(started);
            (
                MAX_HIDDEN_PTY_EVENTS_PER_DRAIN,
                MAX_HIDDEN_PTY_BYTES_PER_DRAIN,
                HIDDEN_PUMP_BUDGET,
            )
        } else if self.hidden {
            (
                MAX_PTY_EVENTS_PER_FRAME,
                HIDDEN_FRAME_BYTES,
                HIDDEN_FRAME_BUDGET,
            )
        } else {
            (
                MAX_PTY_EVENTS_PER_FRAME,
                MAX_PTY_BYTES_PER_FRAME,
                VISIBLE_PUMP_BUDGET,
            )
        };
        let mut out_of_time = false;
        while events < max_events && bytes < max_bytes {
            if events > 0 && started.elapsed() >= budget {
                out_of_time = true;
                break;
            }
            let Some(event) = self.poll_io() else {
                break;
            };
            events += 1;
            match event {
                made_terminal::PtyEvent::Data(data) => {
                    bytes = bytes.saturating_add(data.len());
                    self.output_bytes = self.output_bytes.saturating_add(data.len() as u64);
                    self.core.feed(&data);
                    self.note_cwd_after_feed();
                    rendered = true;
                }
                // An exit queued behind the end of output is taken in this
                // pump: its wake may have been spent on the frame running it.
                made_terminal::PtyEvent::Eof => {
                    self.eof = true;
                }
                made_terminal::PtyEvent::ReadError(message) => {
                    log.record(LogLevel::Warn, format!("terminal read failed: {message}"));
                    self.read_error = Some(message);
                    break;
                }
                made_terminal::PtyEvent::Exited(status) => {
                    log.record(LogLevel::Info, format!("terminal child exited ({status})"));
                    self.exit = Some(status);
                    break;
                }
                made_terminal::PtyEvent::MonitorError(message) => {
                    log.record(
                        LogLevel::Error,
                        format!("terminal child monitor failed: {message}"),
                    );
                    self.monitor_error = Some(message);
                    break;
                }
            }
        }

        self.backlog = out_of_time || events >= max_events || bytes >= max_bytes;
        // Output still queued may say that the shell has left that folder.
        if !self.backlog {
            self.core.settle_cwd(Instant::now());
        }

        let palette = self.palette;
        let replies = self.core.take_replies(|query| palette.reply_rgb(query));
        if !replies.is_empty() {
            self.write_raw(&replies, log);
        }
        if self.core.take_bell() {
            log.record(LogLevel::Info, "terminal bell");
        }

        self.encoder.set_modes(self.core.input_modes());
        // An empty title (OSC 2 with no text) clears it.
        self.title = self.core.title().filter(|title| !title.is_empty());
        self.note_cwd_after_feed();

        if self.exit.is_some()
            || self.eof
            || self.monitor_error.is_some()
            || self.read_error.is_some()
        {
            self.pending_input.clear();
        }

        rendered
    }

    /// Resize both the emulator and the PTY.
    ///
    /// Pending PTY output is drained before the grid changes, so bytes the
    /// child already laid out for the old width are parsed against that width.
    pub fn resize(&mut self, rows: usize, cols: usize, log: &mut DiagnosticLog) {
        let size = self.core.size();
        if size.rows == rows && size.cols == cols {
            return;
        }
        // Output still in flight was laid out for the old size. Consume it
        // before changing the grid: zsh's PROMPT_SP padding only erases its
        // end-of-line marker when the grid is at least as wide as the padding,
        // so shrinking first can strand an inverse "%" on row 0.
        //
        // Residual: this drains once, capped at `MAX_PTY_EVENTS_PER_FRAME`
        // events and `MAX_PTY_BYTES_PER_FRAME` bytes, so bytes the reader thread
        // has not forwarded yet are still parsed at the new width.
        self.pump(log);
        let requested = PtySize {
            rows: rows.clamp(1, u16::MAX as usize) as u16,
            cols: cols.clamp(2, u16::MAX as usize) as u16,
        };
        if let Err(error) = self.resize_io(requested.rows, requested.cols) {
            if self.pty.is_some() || (self.remote_transport.is_some() && !self.input_paused) {
                log.record(LogLevel::Warn, format!("terminal resize failed: {error}"));
            }
        }
        self.options.size = requested;
        self.core.resize(rows, cols);
    }

    /// Remember visible user text so input latency can wait for its echo.
    ///
    /// The marker is a short suffix of the most recent printable input. It is
    /// matched only against rows painted in the current pass, so unrelated
    /// background PTY output cannot complete an input-latency measurement.
    fn note_user_input(&mut self, text: &str) {
        let visible: String = text
            .chars()
            .filter(|character| !character.is_control())
            .collect();
        if visible.is_empty() {
            return;
        }
        self.recent_typed_text.push_str(&visible);
        let chars = self.recent_typed_text.chars().count();
        if chars > INPUT_ECHO_MAX_CHARS * 2 {
            self.recent_typed_text = self
                .recent_typed_text
                .chars()
                .skip(chars - INPUT_ECHO_MAX_CHARS)
                .collect();
        }
        let marker: String = {
            let count = self.recent_typed_text.chars().count();
            self.recent_typed_text
                .chars()
                .skip(count.saturating_sub(INPUT_ECHO_MAX_CHARS))
                .collect()
        };
        self.input_echo = Some(InputEcho::new(Instant::now(), marker));
    }

    /// Return the latency for an input echo that is present in the rows painted
    /// in this pass, if any. This is the paint-side completion point for the
    /// input metric; PTY data alone never completes it.
    fn take_painted_input_latency(
        &mut self,
        snapshot: &TerminalSnapshot,
        damage: &TerminalDamage,
    ) -> Option<Duration> {
        let echo = self.input_echo.as_ref()?;
        if !echo.is_measurable() {
            if echo.started_at.elapsed() >= INPUT_ECHO_TIMEOUT {
                self.input_echo = None;
            }
            return None;
        }
        if echo.started_at.elapsed() >= INPUT_ECHO_TIMEOUT {
            self.input_echo = None;
            return None;
        }
        let painted = if damage.full {
            snapshot.text().contains(&echo.text)
        } else {
            damage
                .lines
                .iter()
                .any(|line| snapshot.row_text(line.row).contains(echo.text.as_str()))
        };
        if !painted {
            return None;
        }
        let started = echo.started_at;
        self.input_echo = None;
        Some(started.elapsed())
    }

    /// Queue already encoded bytes and retry the attachment without blocking.
    fn write(&mut self, bytes: &[u8], log: &mut DiagnosticLog) -> bool {
        if bytes.is_empty() {
            return true;
        }
        if self.input_paused {
            self.pending_input.clear();
            if self.input_notices {
                self.input_notice = Some(
                    "Remote terminal input is paused until the session snapshot is applied."
                        .to_owned(),
                );
            }
            return false;
        }
        let written = self.write_raw(bytes, log);
        if written && !matches!(bytes, b"\x1b[I" | b"\x1b[O") {
            self.input_at = Some(Instant::now());
        }
        if written && bytes.iter().any(|byte| matches!(byte, b'\r' | b'\n')) {
            self.input_submitted = true;
            self.input_submitted_at = Some(Instant::now());
        }
        written
    }

    /// Protocol replies generated by feeding output. Not user input.
    fn write_raw(&mut self, bytes: &[u8], log: &mut DiagnosticLog) -> bool {
        if bytes.is_empty() {
            return true;
        }
        if !self.pending_input.enqueue(bytes) {
            self.input_notice =
                Some("Input buffer full; some input was not sent to the shell.".to_owned());
            return false;
        }
        self.blink_epoch = Instant::now();
        self.flush_pending_input(log);
        true
    }

    fn poll_io(&mut self) -> Option<made_terminal::PtyEvent> {
        if let Some(transport) = self.remote_transport.as_mut() {
            return transport.poll();
        }
        self.pty.as_ref().and_then(PtyProcess::poll)
    }

    fn write_io(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
        if let Some(transport) = self.remote_transport.as_mut() {
            return transport.write(bytes);
        }
        self.pty.as_mut().ok_or(PtyError::Closed)?.write(bytes)
    }

    fn resize_io(&mut self, rows: u16, cols: u16) -> Result<(), PtyError> {
        if let Some(transport) = self.remote_transport.as_mut() {
            return transport.resize(rows, cols);
        }
        self.pty
            .as_mut()
            .ok_or(PtyError::Closed)?
            .resize(rows, cols)
    }

    /// Drain already-queued remote output. `true` means the cap was hit and more
    /// may still be queued. Local panes return an empty burst.
    pub fn drain_remote_burst(&mut self, cap: usize) -> (Vec<u8>, bool) {
        let mut out = Vec::new();
        if self.remote_transport.is_none() {
            return (out, false);
        }
        while out.len() < cap {
            match self.poll_io() {
                Some(made_terminal::PtyEvent::Data(bytes)) => out.extend(bytes),
                Some(other) => self.apply_transport_event(other),
                None => return (out, false),
            }
        }
        (out, true)
    }

    fn apply_transport_event(&mut self, event: made_terminal::PtyEvent) {
        match event {
            made_terminal::PtyEvent::Data(data) => {
                self.output_bytes = self.output_bytes.saturating_add(data.len() as u64);
                self.core.feed(&data);
                self.note_cwd_after_feed();
            }
            made_terminal::PtyEvent::Eof => self.eof = true,
            made_terminal::PtyEvent::ReadError(message) => self.read_error = Some(message),
            made_terminal::PtyEvent::Exited(status) => self.exit = Some(status),
            made_terminal::PtyEvent::MonitorError(message) => self.monitor_error = Some(message),
        }
    }

    fn flush_pending_input(&mut self, log: &mut DiagnosticLog) {
        loop {
            if self.pending_input.is_empty() {
                return;
            }
            let batch = self.pending_input.front_batch().to_vec();
            if self.pty.is_none() && self.remote_transport.is_none() {
                self.pending_input.clear();
                self.input_notice =
                    Some("Shell is no longer running; input was not sent.".to_owned());
                return;
            }
            match self.write_io(&batch) {
                Ok(()) => {
                    self.pending_input.consume(batch.len());
                    self.wrote_input = true;
                }
                Err(PtyError::WouldBlock) => return,
                Err(error) => {
                    self.pending_input.clear();
                    self.input_notice = Some("Terminal input failed; see diagnostics.".to_owned());
                    log.record(LogLevel::Warn, format!("terminal input failed: {error}"));
                    return;
                }
            }
        }
    }

    /// Whether application-side input is waiting for PTY queue capacity.
    pub fn has_pending_input(&self) -> bool {
        !self.pending_input.is_empty()
    }

    fn write_paste(&mut self, text: &str, log: &mut DiagnosticLog) -> bool {
        if !paste_allowed(text.len()) {
            self.input_notice = Some(format!(
                "Paste is {} bytes; the limit is 1 MiB and nothing was pasted.",
                text.len()
            ));
            return false;
        }
        self.clear_selection_for_input();
        let bytes = self.encoder.encode_paste(text);
        self.note_user_input(text);
        self.write(&bytes, log)
    }

    /// Whether the program takes line breaks in a paste as part of its text.
    pub(crate) fn takes_paste_lines(&self) -> bool {
        self.core.input_modes().bracketed_paste
    }

    /// Paste the image at `path`, which agents attach, and then `text`: both or
    /// nothing. Unlike a paste of the user, it never counts as a sent line.
    pub(crate) fn paste_image_and_text(
        &mut self,
        path: &str,
        text: &str,
        log: &mut DiagnosticLog,
    ) -> bool {
        if self.input_paused {
            return false;
        }
        self.clear_selection_for_input();
        let mut bytes = self.encoder.encode_paste(path);
        if !self.takes_paste_lines() {
            bytes.push(b' ');
        }
        bytes.extend(self.encoder.encode_paste(text));
        self.note_user_input(text);
        // A program that ended in the meantime says so there.
        self.input_notice = None;
        self.write_raw(&bytes, log) && self.input_notice.is_none()
    }

    /// Run a command line Made composed at the shell prompt: Ctrl+U first
    /// when `clear_line` (the line editor drops what was half typed), the line
    /// as a paste so line-editor plugins leave its quotes alone, then Return.
    pub fn run_command_line(
        &mut self,
        line: &str,
        clear_line: bool,
        log: &mut DiagnosticLog,
    ) -> bool {
        self.clear_selection_for_input();
        let mut bytes = Vec::new();
        if clear_line {
            bytes.push(0x15);
        }
        bytes.extend(self.encoder.encode_paste(line));
        bytes.push(b'\r');
        self.write(&bytes, log)
    }

    /// Encode and write one key press.
    pub fn send_key(
        &mut self,
        key: TerminalKey,
        modifiers: TerminalModifiers,
        log: &mut DiagnosticLog,
    ) {
        if let TerminalKey::Char(character) = key {
            self.note_user_input(&character.to_string());
        }
        self.clear_selection_for_input();
        let bytes = self.encoder.encode_key(key, modifiers);
        self.write(&bytes, log);
    }

    /// Copy the active selection through the platform clipboard.
    ///
    /// Falls back to egui's clipboard when the native clipboard is unavailable
    /// (for example in a headless smoke environment).
    pub fn copy_selection(
        &mut self,
        platform: &dyn Platform,
        ctx: &egui::Context,
        log: &mut DiagnosticLog,
    ) -> Option<String> {
        let text = self.core.selection_text()?;
        if text.is_empty() {
            return None;
        }
        match platform.clipboard() {
            Ok(mut clipboard) => match clipboard.set_text(&text) {
                Ok(()) => {}
                Err(error) => {
                    log.record(LogLevel::Warn, format!("clipboard write failed: {error}"));
                    ctx.copy_text(text.clone());
                }
            },
            Err(error) => {
                log.record(LogLevel::Warn, format!("clipboard unavailable: {error}"));
                ctx.copy_text(text.clone());
            }
        }
        Some(text)
    }

    /// Write the latest OSC 52 clipboard store from the child to the platform
    /// clipboard.
    ///
    /// Uses the same egui fallback as [`Self::copy_selection`]. Logs record
    /// only the text length, never the text.
    pub fn apply_clipboard_store(
        &mut self,
        platform: &dyn Platform,
        ctx: &egui::Context,
        log: &mut DiagnosticLog,
    ) {
        // A store fed after a resnapshot is newer than one carried across it.
        let carried = self.carried_clipboard_store.take();
        let Some(text) = self.core.take_clipboard_store().or(carried) else {
            return;
        };
        let len = text.len();
        match platform.clipboard() {
            Ok(mut clipboard) => match clipboard.set_text(&text) {
                Ok(()) => {}
                Err(error) => {
                    log.record(
                        LogLevel::Warn,
                        format!("OSC 52 clipboard write of {len} bytes failed: {error}"),
                    );
                    ctx.copy_text(text);
                }
            },
            Err(error) => {
                log.record(
                    LogLevel::Warn,
                    format!("clipboard unavailable for OSC 52 write of {len} bytes: {error}"),
                );
                ctx.copy_text(text);
            }
        }
    }

    /// Paste clipboard text, or forward Ctrl+V when the clipboard holds an
    /// image so the child TUI can read the clipboard natively.
    pub fn paste_clipboard(&mut self, platform: &dyn Platform, log: &mut DiagnosticLog) -> bool {
        self.paste_clipboard_with_mode(platform, log, PasteMode::Native)
    }

    /// Paste clipboard text or an image according to `mode`.
    ///
    /// Native mode forwards Ctrl+V for images so the child TUI can read the
    /// clipboard itself. Path mode saves the image as a private PNG and pastes
    /// its absolute path. Text-only clipboards keep the bracketed-paste path.
    pub(crate) fn paste_clipboard_with_mode(
        &mut self,
        platform: &dyn Platform,
        log: &mut DiagnosticLog,
        mode: PasteMode,
    ) -> bool {
        let mut clipboard = match platform.clipboard() {
            Ok(clipboard) => clipboard,
            Err(error) => {
                self.input_notice = Some("Clipboard unavailable; nothing was pasted.".to_owned());
                log.record(LogLevel::Warn, format!("clipboard unavailable: {error}"));
                return false;
            }
        };

        let image = match clipboard.get_image() {
            Ok(image) => image,
            Err(image_error) => {
                let text = clipboard.get_text();
                return self.paste_text_after_image_error(log, mode, text, image_error);
            }
        };

        if let Some(image) = image {
            if self.remote_image_paste {
                return self.queue_remote_image(&image);
            }
            return match mode {
                PasteMode::Native => self.forward_native_image_paste(log),
                PasteMode::Path => self.paste_image_path(platform, &image, log),
            };
        }

        match clipboard.get_text() {
            Ok(text) if !text.is_empty() => self.write_paste(&text, log),
            Ok(_) => {
                self.input_notice =
                    Some("Clipboard has no readable text or image; nothing was pasted.".to_owned());
                log.record(LogLevel::Info, "clipboard is empty; nothing was pasted");
                false
            }
            Err(error) => {
                self.input_notice =
                    Some("Clipboard has no readable text or image; nothing was pasted.".to_owned());
                log.record(LogLevel::Warn, format!("clipboard read failed: {error}"));
                false
            }
        }
    }

    fn paste_text_after_image_error(
        &mut self,
        log: &mut DiagnosticLog,
        mode: PasteMode,
        text: Result<String, made_platform::PlatformError>,
        image_error: made_platform::PlatformError,
    ) -> bool {
        log.record(
            LogLevel::Warn,
            format!("clipboard image read failed: {image_error}"),
        );
        if self.remote_image_paste {
            self.fail_remote_image_paste();
            return false;
        }
        match text {
            Ok(text) if !text.is_empty() => return self.write_paste(&text, log),
            Ok(_) => {}
            Err(error) => {
                log.record(LogLevel::Warn, format!("clipboard read failed: {error}"));
            }
        }
        if mode == PasteMode::Native {
            self.input_notice = Some(
                "Clipboard has no readable text or image; forwarded Ctrl+V to the shell."
                    .to_owned(),
            );
            self.clear_selection_for_input();
            self.write(&[0x16], log)
        } else {
            self.input_notice =
                Some("Clipboard has no readable text or image; nothing was pasted.".to_owned());
            false
        }
    }

    fn queue_remote_image(&mut self, image: &ClipboardImage) -> bool {
        // While a silent reconnection runs, input is refused without a word.
        if self.input_paused && !self.input_notices {
            self.pending_image_png = None;
            return false;
        }
        if self.input_paused || self.pending_image_png.is_some() || self.remote_transport.is_none()
        {
            self.fail_remote_image_paste();
            return false;
        }
        let png = match image.to_png() {
            Ok(png)
                if !png.is_empty()
                    && u64::try_from(png.len()).unwrap_or(u64::MAX)
                        <= made_remote::protocol::MAX_UPLOAD_BYTES =>
            {
                png
            }
            _ => {
                self.fail_remote_image_paste();
                return false;
            }
        };
        self.pending_image_png = Some(png);
        self.input_notice = Some(
            "Uploading the clipboard image. Nothing is pasted until the remote path is ready."
                .to_owned(),
        );
        true
    }

    fn forward_native_image_paste(&mut self, log: &mut DiagnosticLog) -> bool {
        self.clear_selection_for_input();
        self.write(&[0x16], log)
    }

    fn paste_image_path(
        &mut self,
        platform: &dyn Platform,
        image: &ClipboardImage,
        log: &mut DiagnosticLog,
    ) -> bool {
        let paths = match platform.app_paths() {
            Ok(paths) => paths,
            Err(error) => {
                self.input_notice =
                    Some("Clipboard image could not be saved; nothing was pasted.".to_owned());
                log.record(
                    LogLevel::Warn,
                    format!("clipboard image path unavailable: {error}"),
                );
                return false;
            }
        };
        let path = match save_clipboard_image_png(&paths.temp_dir, image) {
            Ok(path) => path,
            Err(error) => {
                self.input_notice =
                    Some("Clipboard image could not be saved; nothing was pasted.".to_owned());
                log.record(
                    LogLevel::Warn,
                    format!("clipboard image save failed: {error}"),
                );
                return false;
            }
        };
        let Some(path) = path.to_str() else {
            self.input_notice =
                Some("Clipboard image could not be saved; nothing was pasted.".to_owned());
            log.record(
                LogLevel::Warn,
                "clipboard image path is not valid UTF-8; nothing was pasted",
            );
            return false;
        };
        self.write_paste(path, log)
    }

    /// Hand over the local child, to be ended away from the interface. The
    /// pane keeps its picture and takes no input.
    pub(crate) fn take_child(&mut self) -> Option<PtyProcess> {
        self.pending_input.clear();
        self.input_notice = None;
        self.still = true;
        self.remote_transport = None;
        self.pty.take()
    }

    /// Terminate and reap the child. Idempotent.
    pub fn terminate(&mut self, log: &mut DiagnosticLog) {
        self.pending_input.clear();
        self.input_notice = None;
        let already_exited = self.exit.is_some();
        if let Some(mut pty) = self.pty.take() {
            match pty.terminate() {
                Ok(status) => {
                    let message = if already_exited {
                        format!("terminal child had exited ({status})")
                    } else {
                        format!("terminal child terminated ({status})")
                    };
                    log.record(LogLevel::Info, message);
                    self.exit = Some(status);
                }
                Err(error) => {
                    log.record(
                        LogLevel::Warn,
                        format!("terminal child termination failed: {error}"),
                    );
                }
            }
        }
    }

    /// The folder the next [`Self::relaunch`] starts in.
    pub(crate) fn set_launch_folder(&mut self, folder: PathBuf) {
        self.options.cwd = folder;
    }

    /// The next launch goes without the last `count` arguments of this one.
    pub(crate) fn drop_last_arguments(&mut self, count: usize) {
        let kept = self.options.args.len().saturating_sub(count);
        self.options.args.truncate(kept);
    }

    /// Relaunch the shell with the same options after it exited.
    pub fn relaunch(
        &mut self,
        platform: &dyn Platform,
        log: &mut DiagnosticLog,
    ) -> Result<(), PtyError> {
        self.terminate(log);
        let mut options = self.options.clone();
        if launch_resume_token(&options).is_some() {
            options.env.retain(|(key, _)| key != RESUME_TOKEN_ENV);
            if let Some(token) = ResumeToken::generate() {
                options = options.with_env(RESUME_TOKEN_ENV, token.as_env_value());
            } else {
                options = options.without_env(RESUME_TOKEN_ENV);
            }
        }
        let pty = PtyProcess::spawn(platform, options.clone())?;
        self.core = TerminalCore::with_size(self.core.size(), SCROLLBACK_LINES);
        self.core.set_resume_token(launch_resume_token(&options));
        self.options = options;
        self.replaced_core();
        self.reset_for_new_child(pty);
        self.cwd_reports_seen = 0;
        self.title = None;
        self.cwd = None;
        log.record(
            LogLevel::Info,
            format!("terminal {} relaunched", self.target.log_label()),
        );
        Ok(())
    }

    /// Start `options` as `target` in this pane after its child exited,
    /// keeping the screen and scrollback the old child left. Output still
    /// queued from that child is shown first, and the modes it may have left
    /// set (alternate screen, mouse and keyboard reporting, bracketed paste,
    /// hidden cursor) are reset before the new child starts at the pane's
    /// current size.
    pub fn relaunch_in_place(
        &mut self,
        platform: &dyn Platform,
        options: PtyOptions,
        target: TerminalTarget,
        log: &mut DiagnosticLog,
    ) -> Result<(), PtyError> {
        // The exit can be reported before the reader forwarded the child's
        // last bytes: read on until the output closes, briefly. A process the
        // child left behind may hold the PTY open and keep writing, so the
        // deadline ends the drain even while output keeps arriving.
        if let Some(pty) = self.pty.as_ref() {
            let deadline = Instant::now() + EXIT_OUTPUT_DRAIN;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let Ok(made_terminal::PtyEvent::Data(data)) = pty.recv_timeout(remaining) else {
                    break;
                };
                self.output_bytes = self.output_bytes.saturating_add(data.len() as u64);
                self.core.feed(&data);
            }
        }
        self.terminate(log);
        let options = options.with_size(self.options.size);
        let pty = PtyProcess::spawn(platform, options.clone())?;
        self.core.feed(LEAVE_PROGRAM_MODES);
        self.core.set_resume_token(launch_resume_token(&options));
        self.options = options;
        self.target = target;
        self.reset_for_new_child(pty);
        // Reports the old child made are not the new child's.
        self.cwd_reports_seen = self.core.cwd_report_count();
        self.title = None;
        self.cwd = self.core.cwd().map(Path::to_path_buf);
        log.record(
            LogLevel::Info,
            format!("terminal {} started in place", self.target.log_label()),
        );
        Ok(())
    }

    /// A remote child gave way to another one in this pane (the companion
    /// started the shell after a TUI exited): forget the exit and the input
    /// state of the old child and name the new program, keeping the screen,
    /// the scrollback and the transport. Output still to come from the
    /// companion carries the old child's last bytes and the mode reset.
    pub fn restart_remote_in_place(&mut self, target: TerminalTarget) {
        self.target = target;
        self.exit_banner_forced = false;
        self.open_shell_failure = None;
        self.reset_child_state();
        // Reports the old child made are not the new child's.
        self.cwd_reports_seen = self.core.cwd_report_count();
        self.title = None;
        self.cwd = self.core.cwd().map(Path::to_path_buf);
    }

    /// Show the exit banner of a remote child's clean exit: the host did not
    /// answer it with a replacement shell or by closing the tab.
    pub fn force_exit_banner(&mut self) {
        self.exit_banner_forced = true;
    }

    /// Attach a freshly spawned child and clear what belonged to the old one.
    fn reset_for_new_child(&mut self, mut pty: PtyProcess) {
        if let Some(wake) = self.wake.clone() {
            pty.set_wake(wake.clone());
            // The child may have spoken before the callback was installed.
            wake();
        }
        self.pty = Some(pty);
        self.reset_child_state();
    }

    /// Clear what belonged to the child that is gone.
    fn reset_child_state(&mut self) {
        self.encoder = InputEncoder::new(self.core.input_modes());
        self.exit = None;
        self.monitor_error = None;
        self.read_error = None;
        self.eof = false;
        self.selection = None;
        self.selecting = false;
        self.selection_anchor = None;
        self.mouse_button_down = None;
        self.presses_here = 0;
        self.link_press = false;
        self.local_scroll_remainder = 0.0;
        self.report_scroll_remainder = 0.0;
        self.focused = false;
        self.ime.reset();
        self.ime_preedit.clear();
        self.pending_input.clear();
        self.input_notice = None;
        self.carried_clipboard_store = None;
        self.wrote_input = false;
        self.input_echo = None;
        self.recent_typed_text.clear();
        self.cwd_changed_at = None;
        self.focus_on_next_frame = true;
        self.renderer.invalidate_all();
    }

    /// Whether any cells are selected or a selection is in progress.
    #[cfg(test)]
    pub(crate) fn has_selection(&self) -> bool {
        self.selecting || self.selection.is_some() || self.core.has_selection()
    }

    /// Visible screen text.
    #[cfg(test)]
    pub(crate) fn screen_text(&self) -> String {
        self.core.screen_text()
    }

    /// Draw the terminal and process input.
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        platform: &dyn Platform,
        metrics: &mut Metrics,
        log: &mut DiagnosticLog,
    ) -> TerminalUiOutput {
        let mut output = TerminalUiOutput::default();
        self.sync_visibility(ui.ctx(), log);
        if !self.visible {
            return output;
        }
        self.wrote_input = false;
        let ctx = ui.ctx().clone();

        let measured = CellMetrics::from_context(&ctx, self.font_size);
        self.renderer.set_metrics(measured);
        let cell_metrics = self.renderer.metrics();

        let desired = ui.available_size();
        let (pane_rect, response) = ui.allocate_exact_size(desired, Sense::click_and_drag());
        self.focus_id = Some(response.id);
        if pane_rect.width() <= TERMINAL_PADDING || pane_rect.height() <= TERMINAL_PADDING {
            return output;
        }

        let screen = ui.ctx().content_rect();
        let card_radius =
            crate::theme::Layout::for_window(screen.width(), screen.height()).card_radius as f32;
        let content = terminal_content_layout(
            pane_rect,
            cell_metrics,
            self.core.alternate_screen(),
            card_radius,
        );
        self.resize(content.size.rows, content.size.cols, log);
        let grid_size = self.core.size();
        let grid_rect = content.grid_rect;

        // Focus reporting and keyboard input.
        if std::mem::take(&mut self.focus_on_next_frame) {
            // A relaunched shell must receive focus-in and keyboard input even
            // when the Restart button held focus during the restart.
            response.request_focus();
        }
        let exclusion = self.pointer_exclusion;
        let excluded = |pos: egui::Pos2| exclusion.is_some_and(|rect| rect.contains(pos));
        let pointer_pressed = ctx.input(|input| {
            input.pointer.any_pressed()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pos| pane_rect.contains(pos) && !excluded(pos))
        });
        if self.still {
            // Nothing takes input any more.
        } else if response.clicked() || pointer_pressed {
            response.request_focus();
        } else if ctx.memory(|memory| memory.focused().is_none()) {
            // The terminal is the primary input surface. Give it focus on the
            // first frame and whenever no other widget has claimed focus.
            response.request_focus();
        }
        // Keep navigation keys inside the terminal while it owns keyboard
        // focus. The encoder still receives Tab/arrows/Escape as child input;
        // egui must not move focus to another widget at the same time.
        ctx.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        let window_focused = ctx.input(|input| input.viewport().focused.unwrap_or(true));
        let focused = response.has_focus() && window_focused && !self.still;
        if focused != self.focused {
            self.focused = focused;
            if focused {
                self.blink_epoch = Instant::now();
            }
            let bytes = self.encoder.encode_focus(focused);
            self.write(&bytes, log);
            if !focused {
                self.ime_preedit.clear();
                platform.normalize_ime(&mut self.ime, ImeEvent::Cancel);
            }
        }

        if focused {
            self.process_keyboard(&ctx, platform, log, &mut output);
        }
        if output.input_sent {
            ctx.request_repaint();
        }
        if !self.still {
            self.process_pointer(
                &ctx,
                &response,
                content.grid_rect,
                cell_metrics,
                platform,
                log,
                &mut output,
            );
        }
        let pane_hovered = response.hovered();
        // The kept snapshot is moved out for the frame so the rest of it can
        // borrow the pane; it must be updated before the damage is taken.
        let mut snapshot = std::mem::take(&mut self.snapshot);
        self.core.update_snapshot(&mut snapshot);
        let damage = self.core.take_damage();
        let selection = self.selection;
        self.renderer
            .frame(&snapshot, &damage, selection, &self.palette);
        // The card already paints opaque BG_TERMINAL with the radius in
        // alternate-screen mode. A square body fill would cover the corner
        // cutouts that should show the backdrop.
        let painter = ui.painter_at(pane_rect);
        self.grid_paint_count = self.grid_paint_count.saturating_add(1);
        self.last_grid_paint_visible = self.visible;
        let blink_elapsed = self.blink_epoch.elapsed();
        let cursor_blink_on = cursor_blink_on(snapshot.cursor.blinking, focused, blink_elapsed);
        let options = PaintOptions {
            font_size: self.font_size,
            metrics: cell_metrics,
            focused,
            cursor_blink_on,
        };
        // Without a wgpu render state (a harness with no GPU) there is no
        // shared atlas or callback target, and the grid draws nothing. The
        // app always has one.
        if let Some(shared) = GridShared::get(&ctx) {
            self.paint_grid_on_gpu(&painter, &shared, &content, snapshot.cursor, options);
        }
        if let Some(delay) = cursor_blink_repaint_after(snapshot.cursor, focused, blink_elapsed) {
            ctx.request_repaint_after(delay);
        }
        self.process_scrollbar(ui, pane_rect, grid_size, pane_hovered);
        if let Some(elapsed) = self.take_painted_input_latency(&snapshot, &damage) {
            metrics.record_input_latency(elapsed);
        }
        let cursor = snapshot.cursor;
        self.snapshot = snapshot;
        self.paint_hovered_link(&ctx, &painter, pane_hovered, grid_rect, cell_metrics);

        let cursor_position = content.origin
            + Vec2::new(
                cursor.col as f32 * cell_metrics.width,
                cursor.row as f32 * cell_metrics.height,
            );
        if focused {
            // The terminal is not an egui text widget, so it requests IME the
            // way one does: every focused frame. egui-winit enables IME while
            // this output is present and disables it once it is absent, which
            // macOS needs for dead-key composition.
            let cursor_rect = Rect::from_min_size(
                cursor_position,
                Vec2::new(cell_metrics.width, cell_metrics.height),
            );
            ctx.output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Terminal,
                    rect: grid_rect,
                    cursor_rect,
                    should_interrupt_composition: false,
                });
            });
        }

        if !self.ime_preedit.is_empty() {
            let position = cursor_position;
            painter.rect_filled(
                Rect::from_min_size(
                    position,
                    Vec2::new(
                        (self.ime_preedit.chars().count() as f32) * cell_metrics.width,
                        cell_metrics.height,
                    ),
                ),
                2.0,
                crate::theme::BG_SELECTED,
            );
            painter.text(
                position,
                egui::Align2::LEFT_TOP,
                &self.ime_preedit,
                crate::render::terminal_font(self.font_size),
                crate::theme::TEXT_PRIMARY,
            );
        }

        self.paint_shell_state(ui, grid_rect, &mut output);

        if let Some(notice) = self.input_notice.take() {
            output.notice = Some(match output.notice {
                Some(existing) => format!("{existing}; {notice}"),
                None => notice,
            });
        }
        output.input_sent = self.wrote_input;
        if self.has_pending_input() {
            ctx.request_repaint();
        }

        output
    }

    /// Draw the grid of the latest [`GridRenderer::frame`] with the paint
    /// callback: bring the pane's records up to date (only rows with a new
    /// content id are built) and hand the GPU what it needs to catch up.
    ///
    /// The shared atlas is finished once per pass by the app, after every
    /// pane has built its records.
    fn paint_grid_on_gpu(
        &mut self,
        painter: &egui::Painter,
        shared: &GridShared,
        content: &TerminalContentLayout,
        cursor: made_terminal::CursorSnapshot,
        options: PaintOptions,
    ) {
        let ctx = painter.ctx();
        let pixels_per_point = ctx.pixels_per_point();
        {
            let mut atlas = shared.atlas.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::make_mut(&mut self.gpu.store).sync(
                &mut self.renderer,
                &self.palette,
                &mut atlas,
                ctx,
                RecordParams {
                    origin: content.origin,
                    font_size: options.font_size,
                    metrics: options.metrics,
                    pixels_per_point,
                },
            );
        }
        self.gpu
            .evictions
            .get_or_insert_with(|| shared.evictions.clone());
        let size = self.renderer.size();
        let callback = GridCallback {
            pane: self.gpu.id,
            target_format: shared.target_format,
            evictions: shared.evictions.clone(),
            atlas: Arc::clone(&shared.atlas),
            store: Arc::clone(&self.gpu.store),
            geometry: GridGeometry {
                origin: content.origin,
                metrics: options.metrics,
                pixels_per_point,
                cols: size.cols,
                rows: size.rows,
            },
            cursor: cursor_painted(cursor, options).then_some(CursorPaint {
                col: cursor.col,
                row: cursor.row,
                shape: cursor.shape,
                focused: options.focused,
                color: self.palette.cursor,
            }),
        };
        painter.add(paint_callback(content.grid_rect, callback));
    }

    fn process_keyboard(
        &mut self,
        ctx: &egui::Context,
        platform: &dyn Platform,
        log: &mut DiagnosticLog,
        output: &mut TerminalUiOutput,
    ) {
        let events = ctx.input(|input| input.events.clone());
        let active_modifiers = ctx.input(|input| input.modifiers);
        let mut copied = false;
        let mut pasted = false;
        for event in events {
            match event {
                Event::Text(text) => {
                    // Modified keys are encoded from the logical key path so
                    // Ctrl/Alt/Super are not lost or duplicated.
                    if active_modifiers.ctrl
                        || active_modifiers.alt
                        || active_modifiers.command
                        || active_modifiers.mac_cmd
                    {
                        continue;
                    }
                    self.clear_selection_for_input();
                    let bytes = self.encoder.encode_text(&text);
                    self.note_user_input(&text);
                    self.write(&bytes, log);
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    if key == Key::F6 {
                        // Reserved app shortcut: leave terminal focus without
                        // encoding a byte for the child process.
                        output.focus_exit_requested = true;
                        continue;
                    }
                    self.handle_key(
                        ctx,
                        platform,
                        key,
                        modifiers,
                        log,
                        output,
                        &mut copied,
                        &mut pasted,
                    );
                }
                Event::Paste(text) => {
                    if !pasted && !text.is_empty() {
                        pasted = self.write_paste(&text, log);
                    }
                }
                Event::Copy => {
                    if !copied {
                        if let Some(text) = self.copy_selection(platform, ctx, log) {
                            output.notice =
                                Some(format!("copied {} characters", text.chars().count()));
                            copied = true;
                        }
                    }
                }
                Event::Ime(ime) => match ime {
                    egui::ImeEvent::Preedit { text, .. } => {
                        self.ime_preedit = text.clone();
                        platform.normalize_ime(&mut self.ime, ImeEvent::Preedit(text));
                    }
                    egui::ImeEvent::Commit(text) => {
                        self.ime_preedit.clear();
                        if let Some(committed) =
                            platform.normalize_ime(&mut self.ime, ImeEvent::Commit(text.clone()))
                        {
                            self.clear_selection_for_input();
                            let bytes = self.encoder.encode_text(&committed);
                            self.note_user_input(&committed);
                            self.write(&bytes, log);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_key(
        &mut self,
        ctx: &egui::Context,
        platform: &dyn Platform,
        key: Key,
        modifiers: egui::Modifiers,
        log: &mut DiagnosticLog,
        output: &mut TerminalUiOutput,
        copied: &mut bool,
        pasted: &mut bool,
    ) {
        match route_key(key, modifiers, &self.encoder, self.core.has_selection()) {
            KeyRoute::CopySelection => {
                if !*copied {
                    if let Some(text) = self.copy_selection(platform, ctx, log) {
                        output.notice = Some(format!("copied {} characters", text.chars().count()));
                        *copied = true;
                    }
                }
            }
            KeyRoute::PasteClipboard => {
                if !*pasted {
                    *pasted = self.paste_clipboard_with_mode(platform, log, PasteMode::Native);
                }
            }
            KeyRoute::PasteClipboardPath => {
                if !*pasted {
                    *pasted = self.paste_clipboard_with_mode(platform, log, PasteMode::Path);
                }
            }
            KeyRoute::Ignore => {}
            KeyRoute::Write(bytes) => {
                self.clear_selection_for_input();
                self.write(&bytes, log);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_pointer(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        grid_rect: Rect,
        cell_metrics: CellMetrics,
        platform: &dyn Platform,
        log: &mut DiagnosticLog,
        output: &mut TerminalUiOutput,
    ) {
        if !ctx.input(|input| input.pointer.any_down()) {
            self.mouse_button_down = None;
        }
        // A drag that another widget owns (a tab, the splitter) is not ours,
        // however far over the grid it travels or where it is released, and
        // cancelling it must not hand its release to the grid either.
        let foreign_drag = [ctx.dragged_id(), ctx.drag_stopped_id()]
            .into_iter()
            .flatten()
            .any(|id| id != response.id);
        let events = ctx.input(|input| input.events.clone());
        let mouse_mode = self.core.input_modes().mouse_mode;
        let core_size = self.core.size();
        let exclusion = self.pointer_exclusion;
        let cell_at =
            |pos: egui::Pos2| grid_cell_at(pos, grid_rect, cell_metrics, core_size, exclusion);

        for event in events {
            match event {
                Event::PointerButton { .. } | Event::PointerMoved(_) if foreign_drag => {}
                // The release of a press made before the window lost the focus
                // may never arrive; egui keeps the button down meanwhile.
                Event::WindowFocused(false) => {
                    self.presses_here = 0;
                    self.link_press = false;
                    self.local_scroll_remainder = 0.0;
                    self.report_scroll_remainder = 0.0;
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    // Always clear the held-button state on release, including
                    // releases outside the grid or over the scrollbar.
                    if !pressed {
                        self.mouse_button_down = None;
                        if self.presses_here == 0 {
                            continue;
                        }
                        self.presses_here -= 1;
                        // The release of a link click is not the program's,
                        // wherever it lands (over the card the click opened,
                        // or outside the grid).
                        if button == egui::PointerButton::Primary
                            && std::mem::take(&mut self.link_press)
                        {
                            continue;
                        }
                    }
                    let Some(point) = cell_at(pos) else {
                        if !pressed && self.selecting {
                            self.finish_local_selection_outside(platform, ctx, log, output);
                        }
                        continue;
                    };
                    response.request_focus();
                    if pressed {
                        self.presses_here = self.presses_here.saturating_add(1);
                    }
                    let Some(term_button) = map_pointer_button(button) else {
                        continue;
                    };
                    // Cmd+click (Ctrl+click off macOS) on a link asks the
                    // pane's card to open it. Neither the press nor its
                    // release reaches the program or starts a selection.
                    if term_button == MouseButton::Left && pressed && modifiers.command {
                        if let Some(link) = self.link_under(point) {
                            self.link_press = true;
                            output.link_activated = Some(link.url);
                            continue;
                        }
                    }
                    let shift = modifiers.shift;
                    let local_selection = term_button == MouseButton::Left
                        && local_selection_requested(mouse_mode, shift);
                    if local_selection {
                        if pressed {
                            // A click clears any existing mark. The highlight and
                            // core selection wait until the pointer reaches another cell.
                            self.selecting = true;
                            self.selection_anchor = Some(point);
                            self.selection = None;
                            self.core.clear_selection();
                        } else if self.selecting {
                            self.finish_local_selection(point, platform, ctx, log, output);
                        }
                    } else if forward_mouse_report(mouse_mode, shift) {
                        let kind = if pressed {
                            MouseEventKind::Press
                        } else {
                            MouseEventKind::Release
                        };
                        if pressed {
                            self.mouse_button_down = Some(term_button);
                        }
                        let encoded = self.encoder.encode_mouse(MouseEvent {
                            kind,
                            button: term_button,
                            row: point.row as u16,
                            col: point.col as u16,
                            modifiers: pointer_modifiers(modifiers),
                        });
                        self.write(&encoded, log);
                    }
                }
                Event::PointerMoved(pos) => {
                    let shift = ctx.input(|input| input.modifiers.shift);
                    if self.selecting {
                        if let Some(point) = cell_at(pos) {
                            let anchor = self.selection_anchor.unwrap_or(point);
                            if local_selection_left_anchor(self.selection.is_some(), anchor, point)
                            {
                                self.show_local_selection(anchor, point);
                            }
                        }
                    } else if forward_mouse_report(mouse_mode, shift) {
                        if let Some(point) = cell_at(pos) {
                            let motion = self.core.input_modes().mouse_mode;
                            if motion == MouseMode::Motion
                                || (motion == MouseMode::Drag && self.mouse_button_down.is_some())
                            {
                                let encoded = self.encoder.encode_mouse(MouseEvent {
                                    kind: MouseEventKind::Move,
                                    button: self.mouse_button_down.unwrap_or(MouseButton::None),
                                    row: point.row as u16,
                                    col: point.col as u16,
                                    modifiers: pointer_modifiers(ctx.input(|i| i.modifiers)),
                                });
                                self.write(&encoded, log);
                            }
                        }
                    }
                }
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } => {
                    let hover = ctx.input(|input| input.pointer.hover_pos());
                    let point = hover.and_then(cell_at);
                    if point.is_none() {
                        continue;
                    }
                    if local_scroll_requested(mouse_mode, modifiers.shift) {
                        let lines = accumulate_wheel_steps(
                            &mut self.local_scroll_remainder,
                            unit,
                            delta.y,
                            cell_metrics.height,
                            LOCAL_SCROLL_LINES_PER_NOTCH,
                            core_size.rows as f32,
                        );
                        if lines != 0 {
                            self.selection = None;
                            self.core.clear_selection();
                            self.core.scroll(lines);
                        }
                    } else if forward_mouse_report(mouse_mode, modifiers.shift) {
                        let steps = accumulate_wheel_steps(
                            &mut self.report_scroll_remainder,
                            unit,
                            delta.y,
                            cell_metrics.height * MOUSE_REPORT_CELLS_PER_STEP,
                            1.0,
                            core_size.rows as f32 / LOCAL_SCROLL_LINES_PER_NOTCH,
                        );
                        if steps != 0 {
                            let button = if steps > 0 {
                                MouseButton::WheelUp
                            } else {
                                MouseButton::WheelDown
                            };
                            let point = point.unwrap_or(CellPoint::new(0, 0));
                            let count = steps
                                .unsigned_abs()
                                .min(MAX_MOUSE_REPORT_WHEEL_STEPS as u32)
                                as usize;
                            for _ in 0..count {
                                let encoded = self.encoder.encode_mouse(MouseEvent {
                                    kind: MouseEventKind::Press,
                                    button,
                                    row: point.row as u16,
                                    col: point.col as u16,
                                    modifiers: pointer_modifiers(modifiers),
                                });
                                self.write(&encoded, log);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        // A release that never arrived (focus lost mid-click) leaves no press
        // behind once the pointer is up.
        if !ctx.input(|input| input.pointer.any_down()) {
            self.presses_here = 0;
            self.link_press = false;
        }
    }

    /// The link under a viewport cell. Its text is read as the last painted
    /// frame shows it; an OSC 8 target is read from the live grid, which
    /// output since that frame may have changed. Either way the card shows
    /// the URL that would open.
    fn link_under(&self, point: CellPoint) -> Option<crate::terminal_links::TerminalLink> {
        crate::terminal_links::link_at(&self.snapshot, point.row, point.col, |row, col| {
            self.core.hyperlink_at(row, col)
        })
    }

    /// While Cmd (Ctrl off macOS) is held over a link, underline it and show
    /// the pointing hand, so the user sees what a click would open.
    fn paint_hovered_link(
        &self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        pane_hovered: bool,
        grid_rect: Rect,
        cell_metrics: CellMetrics,
    ) {
        if !pane_hovered {
            return;
        }
        let Some(pos) = ctx.input(|input| {
            input
                .modifiers
                .command
                .then(|| input.pointer.hover_pos())
                .flatten()
        }) else {
            return;
        };
        let size = self.core.size();
        let Some(point) = grid_cell_at(pos, grid_rect, cell_metrics, size, self.pointer_exclusion)
        else {
            return;
        };
        let Some(link) = self.link_under(point) else {
            return;
        };
        for (row, first, last) in link.runs {
            let y = grid_rect.top() + (row + 1) as f32 * cell_metrics.height - 1.0;
            let left = grid_rect.left() + first as f32 * cell_metrics.width;
            let right = grid_rect.left() + (last + 1) as f32 * cell_metrics.width;
            painter.line_segment(
                [egui::pos2(left, y), egui::pos2(right, y)],
                egui::Stroke::new(1.0, crate::theme::ACCENT),
            );
        }
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    fn process_scrollbar(
        &mut self,
        ui: &mut Ui,
        pane_rect: Rect,
        grid_size: TerminalSize,
        pane_hovered: bool,
    ) {
        let history = self.core.history_len();
        let total = history + grid_size.rows;
        if history == 0 {
            return;
        }
        let mut track = scrollbar_track_rect(pane_rect);
        // A button over its top must not hide the thumb.
        if let Some(button) = self.pointer_exclusion {
            if button.intersects(track) && button.bottom() < track.center().y {
                track.min.y = button.bottom() + SCROLLBAR_EDGE_GAP;
            }
        }
        if track.height() <= 1.0 {
            return;
        }
        let thumb_height =
            (track.height() * (grid_size.rows as f32 / total as f32)).clamp(24.0, track.height());
        let offset = self.core.display_offset();
        let progress = if history == 0 {
            0.0
        } else {
            offset as f32 / history as f32
        };
        let thumb_top = track.top() + (track.height() - thumb_height) * (1.0 - progress);
        let response = ui.interact(
            track,
            ui.make_persistent_id("made-terminal-scrollbar"),
            Sense::click_and_drag(),
        );
        if response.dragged() {
            if let Some(pos) = response.interact_pointer_pos() {
                let available = (track.height() - thumb_height).max(1.0);
                let relative = ((pos.y - track.top()) / available).clamp(0.0, 1.0);
                let desired_offset = ((1.0 - relative) * history as f32).round() as i32;
                let delta = desired_offset - offset as i32;
                if delta != 0 {
                    self.selection = None;
                    self.core.clear_selection();
                    self.core.scroll(delta);
                }
            }
        }
        let bar_hot = response.hovered() || response.dragged();
        let fade = ui
            .ctx()
            .animate_bool_with_time(
                ui.make_persistent_id("made-terminal-scrollbar-fade"),
                pane_hovered || bar_hot,
                0.14,
            )
            .clamp(0.0, 1.0);
        if fade <= 0.005 {
            return;
        }
        let (track_color, thumb_color) = scrollbar_paint(fade, bar_hot);
        if track_color.a() > 0 {
            ui.painter().rect_filled(track, 3.0, track_color);
        }
        let thumb_width = scrollbar_thumb_width(track.width(), bar_hot);
        let thumb = Rect::from_min_size(
            egui::Pos2::new(track.right() - thumb_width, thumb_top),
            Vec2::new(thumb_width, thumb_height),
        );
        ui.painter().rect_filled(thumb, 3.0, thumb_color);
    }

    /// Whether a child's end is, or may still turn out to be, a clean exit,
    /// which the workbench answers by replacing the child or closing the tab.
    /// The output of a local child closes a moment before the exit is
    /// reported, so an ended output whose child has not been reaped yet counts
    /// as pending.
    fn clean_exit_pending(&self) -> bool {
        if self.monitor_error.is_some() || self.read_error.is_some() {
            return false;
        }
        // A remote child's clean exit is answered by the host, which starts a
        // shell in this pane or closes the tab, or else shows the banner.
        if self.target.is_remote() {
            return !self.exit_banner_forced && self.exit.as_ref().is_some_and(ExitStatus::success);
        }
        let status = self
            .exit
            .clone()
            .or_else(|| self.pty.as_ref().and_then(PtyProcess::exit_status));
        match status {
            Some(status) => status.success(),
            None => self.eof,
        }
    }

    /// The sentence of the exit banner that names the program and what ended
    /// it, or `None` while no banner is due: the child runs, or its clean exit
    /// is being answered by a replacement shell or by closing the tab.
    pub(crate) fn exit_banner_message(&self) -> Option<String> {
        if self.clean_exit_pending() {
            return None;
        }
        let label = self.target.program_label();
        let message = if let Some(error) = &self.monitor_error {
            Some(format!("{label} monitor failed: {error}"))
        } else if let Some(error) = &self.read_error {
            Some(format!("{label} output failed: {error}"))
        } else if let Some(exit) = &self.exit {
            Some(format!("{label} exited ({exit})."))
        } else if self.eof {
            Some(format!("{label} output closed."))
        } else {
            None
        };
        message.map(|message| match &self.open_shell_failure {
            Some(reason) => format!("{message} Could not open a shell: {reason}"),
            None => message,
        })
    }

    /// The exit banner's action label.
    pub(crate) fn banner_action_label(&self) -> String {
        // The program's exit leaves the SSH link up; only a lost or failed
        // link is not connected.
        let connected = self.remote_transport.as_ref().is_some_and(|transport| {
            matches!(
                transport.status(),
                made_terminal::TransportStatus::Connected
                    | made_terminal::TransportStatus::Exited(_)
            )
        });
        if self.target.is_remote() && connected {
            OPEN_SHELL_LABEL.to_owned()
        } else {
            self.target.restart_label()
        }
    }

    /// Why the remote shell could not be started, shown with the banner.
    pub(crate) fn set_open_shell_failure(&mut self, reason: Option<String>) {
        self.open_shell_failure = reason;
    }

    fn paint_shell_state(&mut self, ui: &mut Ui, grid_rect: Rect, output: &mut TerminalUiOutput) {
        let Some(message) = self.exit_banner_message() else {
            return;
        };
        let message = crate::sanitize::sanitize_display(&message, 400);

        let message_font = egui::FontId::proportional(11.5);
        let max_overlay_width = if grid_rect.width() < 600.0 {
            340.0
        } else {
            520.0
        };
        let overlay_width = (grid_rect.width() - 20.0).min(max_overlay_width).max(180.0);
        // The button is as wide as its label, on one line. Beside the message
        // when that leaves a readable column; otherwise under it.
        let button_font = egui::FontId::proportional(11.5);
        let action_label = self.banner_action_label();
        let button_width = ui
            .painter()
            .layout_no_wrap(
                action_label.clone(),
                button_font.clone(),
                crate::theme::WARNING,
            )
            .size()
            .x
            + 20.0;
        let side_by_side = overlay_width - 20.0 - button_width - 10.0 >= 140.0;
        let text_width = if side_by_side {
            overlay_width - 20.0 - button_width - 10.0
        } else {
            overlay_width - 20.0
        };
        let galley = ui.painter().layout(
            message.clone(),
            message_font,
            crate::theme::WARNING,
            text_width,
        );
        let overlay_height = if side_by_side {
            (galley.size().y + 20.0).max(48.0)
        } else {
            galley.size().y + 20.0 + 24.0 + 8.0
        };
        let overlay = Rect::from_min_size(
            egui::Pos2::new(
                grid_rect.left() + 10.0,
                grid_rect.bottom() - overlay_height - 10.0,
            ),
            Vec2::new(overlay_width, overlay_height),
        );
        ui.painter().rect(
            overlay,
            egui::CornerRadius::same(8),
            crate::theme::BG_ELEVATED,
            egui::Stroke::new(1.0, crate::theme::WARNING),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            overlay.left_top() + Vec2::new(10.0, 10.0),
            galley,
            crate::theme::WARNING,
        );
        let button_rect = if side_by_side {
            Rect::from_min_size(
                egui::Pos2::new(overlay.right() - 10.0 - button_width, overlay.top() + 9.0),
                Vec2::new(button_width, 24.0),
            )
        } else {
            Rect::from_min_size(
                egui::Pos2::new(
                    overlay.right() - 10.0 - button_width,
                    overlay.bottom() - 32.0,
                ),
                Vec2::new(button_width, 24.0),
            )
        };
        let mut action = ui.put(
            button_rect,
            egui::Button::new(
                egui::RichText::new(action_label.clone())
                    .font(button_font)
                    .color(crate::theme::WARNING),
            )
            .wrap_mode(egui::TextWrapMode::Extend)
            .fill(crate::theme::WARNING_TINT)
            .stroke(egui::Stroke::new(1.0, crate::theme::WARNING))
            .corner_radius(egui::CornerRadius::same(6)),
        );
        if action_label == OPEN_SHELL_LABEL {
            action = action.on_hover_text(OPEN_SHELL_TOOLTIP);
        }
        let restart_clicked = action.clicked();
        if restart_clicked {
            output.restart_requested = true;
        }
    }

    fn clear_selection_for_input(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
        self.selecting = false;
        self.core.clear_selection();
    }

    fn show_local_selection(&mut self, anchor: CellPoint, point: CellPoint) {
        if self.selection.is_none() {
            self.core.select_start(anchor.row, anchor.col);
        }
        self.selection = Some(SelectionRange::new(anchor, point).normalized());
        self.core.select_update(point.row, point.col);
    }

    fn finish_local_selection(
        &mut self,
        point: CellPoint,
        platform: &dyn Platform,
        ctx: &egui::Context,
        log: &mut DiagnosticLog,
        output: &mut TerminalUiOutput,
    ) {
        let anchor = self.selection_anchor.take().unwrap_or(point);
        let committed = self.selection.is_some();
        self.selecting = false;
        if local_selection_left_anchor(committed, anchor, point) {
            self.show_local_selection(anchor, point);
            if let Some(text) = self.copy_selection(platform, ctx, log) {
                output.notice = Some(format!("copied {} characters", text.chars().count()));
            }
        } else {
            self.selection = None;
            self.core.clear_selection();
        }
    }

    fn finish_local_selection_outside(
        &mut self,
        platform: &dyn Platform,
        ctx: &egui::Context,
        log: &mut DiagnosticLog,
        output: &mut TerminalUiOutput,
    ) {
        self.selecting = false;
        self.selection_anchor = None;
        if self.selection.is_some() {
            if let Some(text) = self.copy_selection(platform, ctx, log) {
                output.notice = Some(format!("copied {} characters", text.chars().count()));
            }
        } else {
            self.selection = None;
            self.core.clear_selection();
        }
    }
}

fn paste_allowed(byte_len: usize) -> bool {
    byte_len <= MAX_PASTE_BYTES
}

fn local_selection_requested(mouse_mode: MouseMode, shift: bool) -> bool {
    mouse_mode == MouseMode::Off || shift
}

/// Whether the pointer has left the press cell, or a selection is already committed.
fn local_selection_left_anchor(committed: bool, anchor: CellPoint, point: CellPoint) -> bool {
    committed || point != anchor
}

fn local_scroll_requested(mouse_mode: MouseMode, shift: bool) -> bool {
    mouse_mode == MouseMode::Off || shift
}

/// Gap between the scrollbar's right edge and the card's 1px inside border.
///
/// Four points is the spacing-scale step. The 8px hit area stays; only its
/// right edge moves off the border.
const SCROLLBAR_EDGE_GAP: f32 = 4.0;

/// Full 8px scrollbar hit area inside the terminal pane.
///
/// The rightmost pane pixel is the card border. The track ends one border
/// pixel plus [`SCROLLBAR_EDGE_GAP`] inside that edge so the thumb is not
/// flush with the card.
fn scrollbar_track_rect(pane_rect: Rect) -> Rect {
    let right = pane_rect.right() - 1.0 - SCROLLBAR_EDGE_GAP;
    Rect::from_min_max(
        egui::Pos2::new(right - SCROLLBAR_WIDTH, pane_rect.top() + TERMINAL_PADDING),
        egui::Pos2::new(right, pane_rect.bottom() - TERMINAL_PADDING),
    )
}

/// Track and thumb colors for the fading terminal scrollback bar.
///
/// Only the thumb appears when the terminal pane is hovered. The faint track
/// appears only while the bar itself is hovered or dragged, matching egui's
/// floating scrollbars.
fn scrollbar_paint(fade: f32, bar_hot: bool) -> (egui::Color32, egui::Color32) {
    let fade = fade.clamp(0.0, 1.0);
    let track = if bar_hot {
        crate::theme::SCROLL_TRACK.gamma_multiply(fade * 0.45)
    } else {
        egui::Color32::TRANSPARENT
    };
    let thumb = if bar_hot {
        crate::theme::SCROLL_THUMB_HOVER
    } else {
        crate::theme::SCROLL_THUMB
    }
    .gamma_multiply(fade);
    (track, thumb)
}

/// The visible thumb widens to the full 8px hit area on bar hover/drag.
fn scrollbar_thumb_width(track_width: f32, bar_hot: bool) -> f32 {
    if bar_hot {
        track_width
    } else {
        (track_width * 0.65).max(4.0)
    }
}

/// Lines scrolled per discrete mouse-wheel notch in local scrollback.
const LOCAL_SCROLL_LINES_PER_NOTCH: f32 = 3.0;
/// Cell heights of point-unit travel needed for one forwarded mouse-wheel
/// report to a TUI. Matching one cell height per report keeps trackpad
/// scrolling fluid and responsive without bursting multiple reports per event.
const MOUSE_REPORT_CELLS_PER_STEP: f32 = 1.0;
/// Maximum forwarded mouse-wheel reports per event.
const MAX_MOUSE_REPORT_WHEEL_STEPS: usize = 8;

/// Converts one vertical wheel event into whole scroll steps while keeping
/// fractional travel in `remainder` so smooth trackpad motion neither jumps
/// nor stalls. Reversing direction clears the previous remainder immediately.
fn accumulate_wheel_steps(
    remainder: &mut f32,
    unit: egui::MouseWheelUnit,
    delta_y: f32,
    points_per_step: f32,
    steps_per_line: f32,
    steps_per_page: f32,
) -> i32 {
    if !delta_y.is_finite() || delta_y == 0.0 {
        return 0;
    }
    let delta_steps = match unit {
        egui::MouseWheelUnit::Point => delta_y / points_per_step.max(1.0),
        egui::MouseWheelUnit::Line => delta_y * steps_per_line,
        egui::MouseWheelUnit::Page => delta_y * steps_per_page.max(1.0),
    };
    if !delta_steps.is_finite() || delta_steps == 0.0 {
        return 0;
    }
    if *remainder != 0.0 && remainder.signum() != delta_steps.signum() {
        *remainder = 0.0;
    }
    *remainder += delta_steps;
    let whole = remainder.trunc();
    *remainder -= whole;
    whole as i32
}

fn forward_mouse_report(mouse_mode: MouseMode, shift: bool) -> bool {
    mouse_mode != MouseMode::Off && !shift
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasteMode {
    /// Forward Ctrl+V so the child TUI reads the image clipboard itself.
    Native,
    /// Save the image and paste its absolute file path.
    Path,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyRoute {
    CopySelection,
    PasteClipboard,
    PasteClipboardPath,
    Ignore,
    Write(Vec<u8>),
}

fn route_key(
    key: Key,
    modifiers: egui::Modifiers,
    encoder: &InputEncoder,
    has_selection: bool,
) -> KeyRoute {
    let command = modifiers.command || modifiers.ctrl;

    if command && key == Key::C {
        if has_selection {
            return KeyRoute::CopySelection;
        }
        if modifiers.mac_cmd {
            return KeyRoute::Ignore;
        }
        // On Linux/Windows Ctrl+C without a selection is the interrupt
        // character and must reach the child.
    }
    if command && key == Key::V {
        return if modifiers.shift {
            KeyRoute::PasteClipboardPath
        } else {
            KeyRoute::PasteClipboard
        };
    }

    // Super/Command combinations that are not explicitly handled must not leak
    // into the child as plain text. Ctrl/Super+S and Ctrl+X are NOT special:
    // the TUI receives XOFF and CAN, as it expects.
    if modifiers.mac_cmd && !modifiers.ctrl && !matches!(key, Key::C | Key::V) {
        return KeyRoute::Ignore;
    }

    let terminal_modifiers = TerminalModifiers {
        shift: modifiers.shift,
        alt: modifiers.alt,
        ctrl: modifiers.ctrl || modifiers.command,
        super_key: modifiers.mac_cmd,
    };

    if let Some(terminal_key) = map_key(key) {
        return KeyRoute::Write(encoder.encode_key(terminal_key, terminal_modifiers));
    }

    if terminal_modifiers.ctrl || terminal_modifiers.alt || terminal_modifiers.super_key {
        if let Some(character) = key_character(key) {
            let character = if modifiers.shift {
                character.to_ascii_uppercase()
            } else {
                character
            };
            return KeyRoute::Write(
                encoder.encode_key(TerminalKey::Char(character), terminal_modifiers),
            );
        }
    }
    KeyRoute::Ignore
}

fn map_key(key: Key) -> Option<TerminalKey> {
    match key {
        Key::Enter => Some(TerminalKey::Enter),
        Key::Tab => Some(TerminalKey::Tab),
        Key::Backspace => Some(TerminalKey::Backspace),
        Key::Escape => Some(TerminalKey::Escape),
        Key::ArrowUp => Some(TerminalKey::ArrowUp),
        Key::ArrowDown => Some(TerminalKey::ArrowDown),
        Key::ArrowLeft => Some(TerminalKey::ArrowLeft),
        Key::ArrowRight => Some(TerminalKey::ArrowRight),
        Key::Home => Some(TerminalKey::Home),
        Key::End => Some(TerminalKey::End),
        Key::Insert => Some(TerminalKey::Insert),
        Key::Delete => Some(TerminalKey::Delete),
        Key::PageUp => Some(TerminalKey::PageUp),
        Key::PageDown => Some(TerminalKey::PageDown),
        Key::F1 => Some(TerminalKey::Function(1)),
        Key::F2 => Some(TerminalKey::Function(2)),
        Key::F3 => Some(TerminalKey::Function(3)),
        Key::F4 => Some(TerminalKey::Function(4)),
        Key::F5 => Some(TerminalKey::Function(5)),
        Key::F6 => Some(TerminalKey::Function(6)),
        Key::F7 => Some(TerminalKey::Function(7)),
        Key::F8 => Some(TerminalKey::Function(8)),
        Key::F9 => Some(TerminalKey::Function(9)),
        Key::F10 => Some(TerminalKey::Function(10)),
        Key::F11 => Some(TerminalKey::Function(11)),
        Key::F12 => Some(TerminalKey::Function(12)),
        _ => None,
    }
}

/// Base character for a logical key. Shift is applied by the caller.
fn key_character(key: Key) -> Option<char> {
    Some(match key {
        Key::A => 'a',
        Key::B => 'b',
        Key::C => 'c',
        Key::D => 'd',
        Key::E => 'e',
        Key::F => 'f',
        Key::G => 'g',
        Key::H => 'h',
        Key::I => 'i',
        Key::J => 'j',
        Key::K => 'k',
        Key::L => 'l',
        Key::M => 'm',
        Key::N => 'n',
        Key::O => 'o',
        Key::P => 'p',
        Key::Q => 'q',
        Key::R => 'r',
        Key::S => 's',
        Key::T => 't',
        Key::U => 'u',
        Key::V => 'v',
        Key::W => 'w',
        Key::X => 'x',
        Key::Y => 'y',
        Key::Z => 'z',
        Key::Num0 => '0',
        Key::Num1 => '1',
        Key::Num2 => '2',
        Key::Num3 => '3',
        Key::Num4 => '4',
        Key::Num5 => '5',
        Key::Num6 => '6',
        Key::Num7 => '7',
        Key::Num8 => '8',
        Key::Num9 => '9',
        Key::Space => ' ',
        Key::Colon => ':',
        Key::Comma => ',',
        Key::Backslash => '\\',
        Key::Slash => '/',
        Key::Pipe => '|',
        Key::Questionmark => '?',
        Key::Exclamationmark => '!',
        Key::OpenBracket => '[',
        Key::CloseBracket => ']',
        Key::OpenCurlyBracket => '{',
        Key::CloseCurlyBracket => '}',
        Key::Backtick => '`',
        Key::Minus => '-',
        Key::Period => '.',
        Key::Plus => '+',
        Key::Equals => '=',
        Key::Semicolon => ';',
        Key::Quote => '\'',
        _ => return None,
    })
}

/// The grid cell under `pos`, unless it is outside the grid or over the
/// excluded rect (a dialog over the terminal).
fn grid_cell_at(
    pos: egui::Pos2,
    grid_rect: Rect,
    cell_metrics: CellMetrics,
    size: TerminalSize,
    exclusion: Option<Rect>,
) -> Option<CellPoint> {
    if !grid_rect.contains(pos) || exclusion.is_some_and(|rect| rect.contains(pos)) {
        return None;
    }
    let col = ((pos.x - grid_rect.left()) / cell_metrics.width).floor();
    let row = ((pos.y - grid_rect.top()) / cell_metrics.height).floor();
    if col < 0.0 || row < 0.0 {
        return None;
    }
    Some(CellPoint::new(
        (row as usize).min(size.rows.saturating_sub(1)),
        (col as usize).min(size.cols.saturating_sub(1)),
    ))
}

fn map_pointer_button(button: egui::PointerButton) -> Option<MouseButton> {
    match button {
        egui::PointerButton::Primary => Some(MouseButton::Left),
        egui::PointerButton::Secondary => Some(MouseButton::Right),
        egui::PointerButton::Middle => Some(MouseButton::Middle),
        _ => None,
    }
}

fn pointer_modifiers(modifiers: egui::Modifiers) -> TerminalModifiers {
    TerminalModifiers {
        shift: modifiers.shift,
        alt: modifiers.alt,
        ctrl: modifiers.ctrl,
        super_key: modifiers.mac_cmd,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Mutex};

    use made_platform::{
        AppPaths, Clipboard, Environment, PlatformError, PlatformFamily, PluginDirSource,
        PtyRequest, PtySession, ShellSpec, MAX_CLIPBOARD_IMAGE_SIDE,
    };
    use made_terminal::InputModes;

    fn ctrl() -> egui::Modifiers {
        egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        }
    }

    fn cmd() -> egui::Modifiers {
        egui::Modifiers {
            mac_cmd: true,
            command: true,
            ..egui::Modifiers::NONE
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_input_with_a_line_break_counts_as_submitted() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::only_input_with_a_line_break_counts_as_submitted",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path()).with_shell("/bin/sh"),
        )
        .expect("spawn shell");
        let mut log = DiagnosticLog::new();
        assert!(!pane.take_input_submitted());

        pane.send_key(
            TerminalKey::Char('x'),
            TerminalModifiers::default(),
            &mut log,
        );
        assert!(pane.write_paste("no newline", &mut log));
        assert!(!pane.take_input_submitted());

        pane.send_key(TerminalKey::Enter, TerminalModifiers::default(), &mut log);
        assert!(pane.take_input_submitted());
        assert!(!pane.take_input_submitted(), "taken once");

        assert!(pane.write_paste("first\nsecond", &mut log));
        assert!(pane.take_input_submitted());
    }

    #[cfg(unix)]
    #[test]
    fn input_resets_the_cursor_blink_epoch() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::input_resets_the_cursor_blink_epoch",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path()).with_shell("/bin/sh"),
        )
        .expect("spawn shell");
        pane.blink_epoch = Instant::now() - Duration::from_secs(2);
        let stale = pane.blink_epoch;
        let before_input = Instant::now();
        let mut log = DiagnosticLog::new();

        assert!(pane.write(b"x", &mut log));
        assert!(pane.blink_epoch > stale);
        assert!(
            pane.blink_epoch >= before_input,
            "input must reset the blink epoch to the on phase"
        );
    }

    /// zsh's `PROMPT_SP` heuristic writes an inverse-video end-of-line marker
    /// followed by enough padding to fill the width it currently believes it
    /// has. If the first layout pass shrinks the grid before that padding is
    /// parsed, the padding wraps and strands the marker on the top row. Resizing
    /// must consume output produced at the old width first.
    #[cfg(unix)]
    #[test]
    fn resize_parses_pending_zsh_startup_output_at_the_old_width() {
        use std::{fs, process::Command};

        let available = Command::new("zsh")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        if !available {
            eprintln!("PENDING (not passed): zsh executable unavailable");
            return;
        }

        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join(".zshrc"),
            "setopt PROMPT_SP\n\
             PROMPT_EOL_MARK='%S%%%s'\n\
             PROMPT='PROMPT> '\n\
             function made_record_columns { print -r -- \"$COLUMNS\" > \"$HOME/columns\"; }\n\
             precmd_functions+=(made_record_columns)\n",
        )
        .unwrap();

        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(home.path())
                .with_shell("zsh")
                .with_env("HOME", home.path())
                .without_env("ZDOTDIR")
                .with_size(made_platform::PtySize {
                    rows: 36,
                    cols: 120,
                })
                .with_channel_capacity(256),
        )
        .expect("spawn zsh");

        // `precmd` runs before zsh paints the prompt, so the `columns` file
        // appearing proves the first prompt will be laid out at the spawn
        // width: the PTY has not been resized yet.
        let columns_path = home.path().join("columns");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last_columns = String::new();
        loop {
            if let Ok(value) = fs::read_to_string(&columns_path) {
                if value.trim() == "120" {
                    break;
                }
                last_columns = value;
            }
            assert!(
                Instant::now() < deadline,
                "zsh did not report a first prompt at the spawn width; last columns file: {last_columns:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // Let the reader thread forward the prompt and its PROMPT_SP padding
        // into the bounded channel.
        std::thread::sleep(Duration::from_millis(100));

        let ctx = terminal_context();
        let mut metrics = Metrics::new();
        let mut log = DiagnosticLog::new();
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        assert!(
            pane.size().cols < 120,
            "the test viewport must be narrower than the spawn width: {:?}",
            pane.size()
        );
        // Anything that arrived after the layout resize is parsed at the new
        // width and cannot resurrect the old padding.
        let _ = pane.pump(&mut log);
        let snapshot = pane.core.snapshot();
        let first = snapshot.cell(0, 0).unwrap();
        assert!(
            !(first.ch == '%' && first.attributes.inverse),
            "zsh's PROMPT_EOL_MARK survived the first layout resize: row0={:?} row1={:?}",
            snapshot.row_text(0),
            snapshot.row_text(1)
        );
        assert!(
            snapshot.row_text(0).starts_with("PROMPT>"),
            "the prompt must start on row 0 without a blank line: row0={:?} row1={:?}",
            snapshot.row_text(0),
            snapshot.row_text(1)
        );
        let canonical_home = home.path().canonicalize().unwrap();
        assert_eq!(
            pane.cwd.as_deref(),
            Some(canonical_home.as_path()),
            "the launch-local OSC 7 report must still arrive"
        );
        pane.terminate(&mut log);
    }

    #[test]
    fn focus_gain_resets_the_cursor_blink_epoch() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::focus_gain_resets_the_cursor_blink_epoch",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(&platform, PtyOptions::new(temp.path())).unwrap();
        let mut log = DiagnosticLog::new();
        let mut metrics = Metrics::new();
        let ctx = terminal_context();
        for _ in 0..3 {
            let _ = run_terminal_frame(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
        }
        let terminal_focus = pane.focus_id().expect("terminal focus id");
        assert!(pane.is_focused());

        let other_focus = egui::Id::unique("blink-focus-other");
        ctx.memory_mut(|memory| memory.request_focus(other_focus));
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        assert!(!pane.is_focused());

        pane.blink_epoch = Instant::now() - Duration::from_secs(2);
        let before_focus_gain = Instant::now();
        ctx.memory_mut(|memory| memory.request_focus(terminal_focus));
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );

        assert!(pane.is_focused());
        assert!(
            pane.blink_epoch >= before_focus_gain,
            "focus gain must reset the blink epoch to the on phase"
        );
        assert!(cursor_blink_on(true, true, pane.blink_epoch.elapsed()));
        pane.terminate(&mut log);
    }

    #[test]
    fn control_keys_reach_the_encoder_for_the_child_tui() {
        let encoder = InputEncoder::new(InputModes::default());
        assert_eq!(
            route_key(Key::C, ctrl(), &encoder, false),
            KeyRoute::Write(vec![0x03]),
            "Ctrl+C without a selection must be SIGINT"
        );
        assert_eq!(
            route_key(Key::X, ctrl(), &encoder, false),
            KeyRoute::Write(vec![0x18]),
            "Ctrl+X must stay CAN"
        );
        assert_eq!(
            route_key(Key::S, ctrl(), &encoder, false),
            KeyRoute::Write(vec![0x13]),
            "Ctrl+S must stay XOFF for the TUI"
        );
        assert_eq!(
            route_key(Key::V, ctrl(), &encoder, false),
            KeyRoute::PasteClipboard
        );
        assert_eq!(
            route_key(Key::C, ctrl(), &encoder, true),
            KeyRoute::CopySelection
        );
        assert_eq!(route_key(Key::C, cmd(), &encoder, false), KeyRoute::Ignore);
    }

    #[test]
    fn pending_input_is_bounded_and_batched() {
        let mut pending = PendingInput::default();
        assert!(pending.enqueue(b"abc"));
        assert_eq!(pending.front_batch(), b"abc");
        pending.consume(2);
        assert_eq!(pending.len(), 1);
        assert!(!pending.enqueue(&vec![0u8; MAX_PENDING_INPUT_BYTES]));
        assert!(!pending.is_empty());
        pending.clear();
        assert!(pending.is_empty());
        assert!(paste_allowed(MAX_PASTE_BYTES));
        assert!(!paste_allowed(MAX_PASTE_BYTES + 1));
    }

    /// RE-03 and RE-06: a hidden terminal takes its larger drain once per
    /// coalescing window. Frames the window runs in between for other
    /// reasons (typing, the shown tab's output) drain it at the visible caps,
    /// so a busy hidden tab does not lengthen every frame.
    #[cfg(unix)]
    #[test]
    fn a_hidden_terminal_drains_more_only_once_per_coalescing_window() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::a_hidden_terminal_drains_more_only_once_per_coalescing_window",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path())
                .with_shell("/bin/sh")
                .with_args([
                    "-c",
                    "stty -echo; while :; do printf 'hidden flood output line\\n'; done",
                ])
                .with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .expect("spawn flood child");
        let mut log = DiagnosticLog::new();
        pane.set_hidden(true);
        // Let the reader fill its queue, then take the coalesced drain.
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(
            pane.hidden_drain_due_in(),
            Duration::ZERO,
            "first drain is due"
        );
        let mut drain_began = Instant::now();
        assert!(pane.pump(&mut log));
        // The window runs from the start of the drain, and draining a flood
        // can itself take a good part of it on a loaded runner.
        let due_in = pane.hidden_drain_due_in();
        let drained_for = drain_began.elapsed();
        assert!(
            due_in > Duration::ZERO
                && due_in + drained_for >= crate::wake::HIDDEN_COALESCE - HIDDEN_DUE_SLACK,
            "the next coalesced drain waits for the window: due in {due_in:?} after a {drained_for:?} drain"
        );
        // Within the window the queue fills again; a frame for another
        // reason drains at most the small byte cap (plus the chunk that
        // crossed it). Half the rest of the window keeps that frame in it,
        // unless a busy machine sleeps past its end: then the frame took the
        // next coalesced drain, and its window is used instead.
        let deadline = Instant::now() + Duration::from_secs(20);
        let drained = loop {
            std::thread::sleep(pane.hidden_drain_due_in() / 2);
            let (before, window) = (pane.output_bytes(), pane.last_hidden_drain);
            let began = Instant::now();
            let _ = pane.pump(&mut log);
            if pane.last_hidden_drain == window {
                break usize::try_from(pane.output_bytes() - before).unwrap();
            }
            drain_began = began;
            assert!(Instant::now() < deadline, "no frame fell within a window");
        };
        assert!(
            // The reader's chunks are at most 16 KiB.
            drained <= HIDDEN_FRAME_BYTES + 16 * 1024,
            "a frame within the window drained {drained} bytes"
        );
        assert!(pane.has_backlog(), "the flood is left for the next drain");
        // Still waiting for the window, unless the drain became due during the frame.
        assert!(
            pane.hidden_drain_due_in() > Duration::ZERO
                || drain_began.elapsed() >= crate::wake::HIDDEN_COALESCE - HIDDEN_DUE_SLACK,
            "the frame within the window did not take the next drain"
        );
    }

    #[cfg(unix)]
    #[test]
    fn input_latency_waits_for_a_painted_echo_not_background_output() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::input_latency_waits_for_a_painted_echo_not_background_output",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path())
                .with_shell("/bin/sh")
                .with_args([
                    "-c",
                    "stty -echo; i=0; while [ $i -lt 20000 ]; do printf 'flood output\\n'; i=$((i+1)); done; sleep 1",
                ])
                .with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .expect("spawn flood child");
        let mut log = DiagnosticLog::new();
        let mut metrics = Metrics::new();
        let ctx = terminal_context();

        // Wait until the child has executed `stty -echo` and its flood has
        // actually reached the PTY, so startup input cannot be echoed by the
        // line discipline.
        let ready_deadline = Instant::now() + Duration::from_secs(2);
        while pane.output_bytes() == 0 && Instant::now() < ready_deadline {
            let _ = pane.pump(&mut log);
            let _ = run_terminal_frame(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            pane.output_bytes() > 0,
            "the flood child must produce output before the echo test"
        );
        for character in "QZQZ".chars() {
            pane.send_key(
                made_terminal::Key::Char(character),
                made_terminal::Modifiers::default(),
                &mut log,
            );
        }
        for _ in 0..120 {
            let _ = pane.pump(&mut log);
            let _ = run_terminal_frame(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            metrics.input_latency().is_none(),
            "background PTY output alone must not complete input latency: {:?}",
            metrics.input_latency()
        );
        pane.terminate(&mut log);

        // With echo enabled, the same marker becomes a valid painted echo.
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path())
                .with_shell("/bin/sh")
                .with_args(["-c", "cat"])
                .with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .expect("spawn echoing child");
        let mut metrics = Metrics::new();
        for character in "ECHO".chars() {
            pane.send_key(
                made_terminal::Key::Char(character),
                made_terminal::Modifiers::default(),
                &mut log,
            );
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && metrics.input_latency().is_none() {
            let _ = pane.pump(&mut log);
            let _ = run_terminal_frame(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            metrics.input_latency().is_some(),
            "a painted echo must complete input latency"
        );
        pane.terminate(&mut log);
    }

    #[cfg(unix)]
    #[test]
    fn wouldblock_input_is_buffered_for_retry() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::wouldblock_input_is_buffered_for_retry",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path())
                .with_shell("/bin/sh")
                .with_args(["-c", "sleep 2"])
                .with_size(made_platform::PtySize { rows: 24, cols: 80 })
                .with_write_queue_capacity(1),
        )
        .expect("spawn non-reading child");
        let mut log = DiagnosticLog::new();
        // Larger than the PTY pipe + one queued chunk, but not enough to
        // stress unrelated timing-sensitive PTY tests running in parallel.
        let payload = vec![b'x'; 256 * 1024];
        assert!(pane.write(&payload, &mut log));
        assert!(
            pane.has_pending_input(),
            "a full PTY queue must leave application-side input pending"
        );
        // The pending bytes are flushed on subsequent pump calls; terminating
        // clears them without blocking the UI.
        pane.terminate(&mut log);
        assert!(!pane.has_pending_input());
    }

    /// Pump `pane` until `done` holds.
    #[cfg(unix)]
    fn pump_until(pane: &mut TerminalPane, done: impl Fn(&TerminalPane) -> bool) {
        let mut log = DiagnosticLog::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(pane) && Instant::now() < deadline {
            pane.pump(&mut log);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done(pane), "{}", pane.screen_text());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_of_a_running_command_settles_after_the_output_and_never_once_the_child_ended() {
        fn report(mark: &str, folder: &str) -> Vec<u8> {
            format!("\x1b]7;{mark}file:///{folder}\x07").into_bytes()
        }
        fn passing() -> Box<dyn Read + Send> {
            let both = [report("+", "one"), report("+", "two")].concat();
            Box::new(io::Cursor::new(both))
        }
        let temp = tempfile::tempdir().unwrap();
        let mut platform = test_platform(&temp, TestClipboardState::default());
        platform.output = passing;
        let mut pane = spawn_test_pane(&platform);
        // Both were queued long before the first pump, then the time passes.
        std::thread::sleep(Duration::from_millis(350));
        pane.core.feed_at(
            &report("+", "one"),
            Instant::now() - Duration::from_millis(350),
        );
        let mut log = DiagnosticLog::new();
        pump_until(&mut pane, |pane| pane.output_bytes > 0);
        assert_ne!(pane.cwd(), Some(Path::new("/one")));

        // The platform's child may have ended by itself already.
        pane.exit = None;
        pane.core.feed(&report("+", "two"));
        assert!(pane.cwd_settles_in().is_some());
        // The child ends first: nothing asks for a frame any more.
        pane.exit = Some(ExitStatus {
            code: 3,
            signal: None,
        });
        pane.pump(&mut log);
        assert_eq!(pane.cwd_settles_in(), None);
        assert_eq!(pane.cwd(), None);
    }

    /// Output of a child that reported its exit while a process it left
    /// behind keeps writing: the marker, then a line every millisecond.
    struct PacedWriter {
        marker_sent: bool,
    }

    impl Read for PacedWriter {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let line: &[u8] = if std::mem::replace(&mut self.marker_sent, true) {
                std::thread::sleep(Duration::from_millis(1));
                b"tick\n"
            } else {
                b"drain-marker\n"
            };
            buf[..line.len()].copy_from_slice(line);
            Ok(line.len())
        }
    }

    /// Output of a child whose exit was reported while a quiet process it
    /// left behind holds the terminal open.
    struct QuietHolder;

    impl Read for QuietHolder {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(Duration::from_secs(3));
            Ok(0)
        }
    }

    /// Spawn a child printing `output`, whose exit is already reported, and
    /// time the in-place relaunch.
    fn relaunch_past(output: fn() -> Box<dyn Read + Send>) -> (TerminalPane, Duration) {
        let temp = tempfile::tempdir().unwrap();
        let mut platform = test_platform(&temp, TestClipboardState::default());
        platform.output = output;
        let mut pane = spawn_test_pane(&platform);
        // Let the reader start forwarding.
        std::thread::sleep(Duration::from_millis(50));
        let mut log = DiagnosticLog::new();
        let started = Instant::now();
        pane.relaunch_in_place(
            &platform,
            PtyOptions::new(&platform.paths.temp_dir),
            TerminalTarget::Shell,
            &mut log,
        )
        .expect("relaunch in place");
        let elapsed = started.elapsed();
        pane.terminate(&mut log);
        (pane, elapsed)
    }

    /// Scrollback and screen text.
    fn all_text(pane: &TerminalPane) -> String {
        let mut lines: Vec<String> = pane
            .core
            .history(SCROLLBACK_LINES)
            .into_iter()
            .map(|line| line.text)
            .collect();
        lines.push(pane.screen_text());
        lines.join("\n")
    }

    #[test]
    fn relaunch_in_place_stops_draining_a_writer_left_behind() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::relaunch_in_place_stops_draining_a_writer_left_behind",
        ) {
            return;
        }
        let (pane, elapsed) = relaunch_past(|| Box::new(PacedWriter { marker_sent: false }));
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
        assert!(all_text(&pane).contains("drain-marker"));

        // A writer as fast as it can go.
        let (_, elapsed) = relaunch_past(|| Box::new(io::repeat(b'y')));
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[test]
    fn relaunch_in_place_stops_waiting_for_a_quiet_holder() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::relaunch_in_place_stops_waiting_for_a_quiet_holder",
        ) {
            return;
        }
        let (_, elapsed) = relaunch_past(|| Box::new(QuietHolder));
        assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[cfg(unix)]
    #[test]
    fn relaunch_in_place_resets_the_scroll_region_and_keeps_the_cursor() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::relaunch_in_place_resets_the_scroll_region_and_keeps_the_cursor",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let stand_in = |script: &str| {
            PtyOptions::new(temp.path())
                .with_shell("/bin/sh")
                .with_args(["-c", script])
        };
        // The old child leaves a scroll region of rows 3-5 with the cursor on
        // its last row.
        let mut pane = TerminalPane::spawn(
            &platform,
            stand_in("printf '\\033[3;5r\\033[4;1Hhint\\n'; exit 0")
                .with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .expect("spawn the old child");
        pump_until(&mut pane, |pane| pane.exit_status().is_some());
        let mut log = DiagnosticLog::new();
        pane.relaunch_in_place(
            &platform,
            stand_in("printf 'L1\\nL2\\nL3\\nL4\\nL5\\nL6\\n'; sleep 5"),
            TerminalTarget::Shell,
            &mut log,
        )
        .expect("relaunch in place");
        pump_until(&mut pane, |pane| pane.screen_text().contains("L6"));
        let screen = pane.screen_text();
        // Inside a leftover region every new line would scroll rows 3-5 and
        // push the earlier lines out.
        for line in ["hint", "L1", "L2", "L3", "L4", "L5", "L6"] {
            assert!(screen.contains(line), "{line} is missing:\n{screen}");
        }
        assert!(screen.find("hint") < screen.find("L1"), "{screen}");
        pane.terminate(&mut log);
    }

    #[test]
    fn relaunch_clears_focus_ime_and_pending_input() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::relaunch_clears_focus_ime_and_pending_input",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path()).with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .expect("spawn test shell");
        let mut log = DiagnosticLog::new();
        pane.focused = true;
        pane.ime_preedit = "composing".to_owned();
        pane.ime.apply(ImeEvent::Preedit("composing".to_owned()));
        assert!(pane.pending_input.enqueue(b"queued"));
        pane.relaunch(&platform, &mut log).expect("relaunch");
        assert!(!pane.focused);
        assert!(pane.focus_on_next_frame);
        assert!(pane.ime_preedit.is_empty());
        assert!(!pane.ime.is_composing());
        assert!(!pane.has_pending_input());
        assert!(pane.is_running());
        pane.terminate(&mut log);
    }

    #[test]
    fn shift_mouse_routing_overrides_reporting() {
        assert!(local_selection_requested(MouseMode::Click, true));
        assert!(!local_selection_requested(MouseMode::Click, false));
        assert!(local_selection_requested(MouseMode::Off, false));
        assert!(local_scroll_requested(MouseMode::Motion, true));
        assert!(!local_scroll_requested(MouseMode::Motion, false));
        assert!(local_scroll_requested(MouseMode::Off, false));
        assert!(forward_mouse_report(MouseMode::Motion, false));
        assert!(!forward_mouse_report(MouseMode::Motion, true));
        assert!(!forward_mouse_report(MouseMode::Off, false));
    }

    #[test]
    fn wheel_scroll_scales_point_units_and_accumulates_fractional_travel() {
        let cell_height = 18.0;

        // Point-unit trackpad travel in local scrollback moves 1 line per cell
        // height and accumulates small sub-line events instead of jumping.
        let mut local = 0.0;
        assert_eq!(
            accumulate_wheel_steps(
                &mut local,
                egui::MouseWheelUnit::Point,
                6.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                36.0,
            ),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut local,
                egui::MouseWheelUnit::Point,
                6.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                36.0,
            ),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut local,
                egui::MouseWheelUnit::Point,
                6.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                36.0,
            ),
            1
        );

        // Reversing direction discards stale positive remainder immediately.
        assert_eq!(
            accumulate_wheel_steps(
                &mut local,
                egui::MouseWheelUnit::Point,
                12.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                36.0,
            ),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut local,
                egui::MouseWheelUnit::Point,
                -18.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                36.0,
            ),
            -1
        );

        // Discrete mouse wheel notches still move 3 lines in local scrollback
        // and 1 step in mouse-reporting TUIs.
        let mut discrete = 0.0;
        assert_eq!(
            accumulate_wheel_steps(
                &mut discrete,
                egui::MouseWheelUnit::Line,
                1.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                36.0,
            ),
            3
        );

        // Mouse-reporting TUIs emit one trackpad step per cell height.
        let mut report = 0.0;
        assert_eq!(
            accumulate_wheel_steps(
                &mut report,
                egui::MouseWheelUnit::Point,
                9.0,
                cell_height * MOUSE_REPORT_CELLS_PER_STEP,
                1.0,
                12.0,
            ),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut report,
                egui::MouseWheelUnit::Point,
                9.0,
                cell_height * MOUSE_REPORT_CELLS_PER_STEP,
                1.0,
                12.0,
            ),
            1
        );

        // Page units scale by viewport rows, negative fractional deltas
        // accumulate downward, and non-finite / overflow deltas never poison
        // the remainder with NaN.
        let mut page = 0.0;
        assert_eq!(
            accumulate_wheel_steps(
                &mut page,
                egui::MouseWheelUnit::Page,
                -1.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                24.0,
            ),
            -24
        );
        let mut neg = 0.0;
        assert_eq!(
            accumulate_wheel_steps(
                &mut neg,
                egui::MouseWheelUnit::Point,
                -10.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                24.0,
            ),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut neg,
                egui::MouseWheelUnit::Point,
                -10.0,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                24.0,
            ),
            -1
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut neg,
                egui::MouseWheelUnit::Line,
                f32::MAX,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                24.0,
            ),
            0
        );
        assert_eq!(
            accumulate_wheel_steps(
                &mut neg,
                egui::MouseWheelUnit::Point,
                f32::NAN,
                cell_height,
                LOCAL_SCROLL_LINES_PER_NOTCH,
                24.0,
            ),
            0
        );
        assert!(neg.is_finite());
    }

    #[test]
    fn local_selection_commits_only_after_the_pointer_reaches_another_cell() {
        let anchor = CellPoint::new(1, 2);
        let other = CellPoint::new(1, 5);
        assert!(
            !local_selection_left_anchor(false, anchor, anchor),
            "a click without leaving the cell must not highlight or copy"
        );
        assert!(local_selection_left_anchor(false, anchor, other));
        assert!(
            local_selection_left_anchor(true, anchor, anchor),
            "returning to the anchor after a drag still counts as a selection"
        );
    }

    #[test]
    fn click_does_not_select_or_copy_and_a_drag_to_another_cell_does() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::click_does_not_select_or_copy_and_a_drag_to_another_cell_does",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut log = DiagnosticLog::new();
        let mut pane = spawn_quiet_pane(&platform, temp.path(), &mut log);
        let mut metrics = Metrics::new();
        let ctx = terminal_context();
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        pane.core.feed(b"hello world");
        let metrics_cells = pane.renderer.metrics();
        let origin = egui::pos2(TERMINAL_PADDING + 1.0, TERMINAL_PADDING + 1.0);
        let other = origin + egui::vec2(metrics_cells.width * 3.0, 0.0);
        let press = |pos: egui::Pos2, pressed: bool, shift: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers {
                shift,
                ..egui::Modifiers::NONE
            },
        };

        let clicked = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(origin, true, false)],
        );
        assert!(
            pane.selection.is_none(),
            "a press must not highlight a cell"
        );
        assert!(!pane.core.has_selection());
        assert!(clicked.notice.is_none());
        let released = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(origin, false, false)],
        );
        assert!(pane.selection.is_none());
        assert!(!pane.core.has_selection());
        assert!(released.notice.is_none(), "a click must not copy");

        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(origin, true, false)],
        );
        let dragged = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::PointerMoved(other)],
        );
        assert!(
            pane.selection.is_some(),
            "a drag to another cell must select"
        );
        assert!(pane.core.has_selection());
        assert!(dragged.notice.is_none(), "copy waits for release");
        let copied = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(other, false, false)],
        );
        assert!(
            copied.notice.as_deref().unwrap_or("").contains("copied"),
            "releasing a drag must still copy: {:?}",
            copied.notice
        );

        // A later click clears the selection and does not copy it again.
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(other, true, false)],
        );
        assert!(pane.selection.is_none());
        assert!(!pane.core.has_selection());
        let cleared = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(other, false, false)],
        );
        assert!(cleared.notice.is_none());
        pane.terminate(&mut log);
    }

    #[test]
    fn typing_clears_an_existing_terminal_selection() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::typing_clears_an_existing_terminal_selection",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut log = DiagnosticLog::new();
        let mut pane = spawn_quiet_pane(&platform, temp.path(), &mut log);
        let mut metrics = Metrics::new();
        let ctx = terminal_context();
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        pane.core.feed(b"hello world");
        let mark = |pane: &mut TerminalPane| {
            pane.core.select_start(0, 0);
            pane.core.select_update(0, 4);
            pane.selection = Some(SelectionRange::new(
                CellPoint::new(0, 0),
                CellPoint::new(0, 4),
            ));
            assert!(
                pane.selection.is_some() && pane.core.has_selection(),
                "the mark must exist before input"
            );
        };
        let assert_cleared = |pane: &TerminalPane, kind: &str| {
            assert!(
                pane.selection.is_none() && !pane.core.has_selection(),
                "{kind} must clear the selection mark"
            );
        };

        mark(&mut pane);
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::Text("x".to_owned())],
        );
        assert_cleared(&pane, "typed text");

        mark(&mut pane);
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_cleared(&pane, "a writing key");

        mark(&mut pane);
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::Ime(egui::ImeEvent::Commit("ime".to_owned()))],
        );
        assert_cleared(&pane, "an IME commit");

        mark(&mut pane);
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::Paste("pasted".to_owned())],
        );
        assert_cleared(&pane, "a paste");

        mark(&mut pane);
        let copied = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::Key {
                key: egui::Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    ctrl: true,
                    ..egui::Modifiers::NONE
                },
            }],
        );
        assert!(
            pane.selection.is_some() && pane.core.has_selection(),
            "copy must keep the selection mark"
        );
        assert!(
            copied.notice.as_deref().unwrap_or("").contains("copied"),
            "copy must still copy: {:?}",
            copied.notice
        );
        pane.terminate(&mut log);
    }

    #[test]
    fn shift_drag_in_a_mouse_reporting_tui_selects_locally() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::shift_drag_in_a_mouse_reporting_tui_selects_locally",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut log = DiagnosticLog::new();
        let mut pane = spawn_quiet_pane(&platform, temp.path(), &mut log);
        let mut metrics = Metrics::new();
        let ctx = terminal_context();
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        pane.core.feed(b"\x1b[?1000hhello");
        assert_eq!(pane.core.input_modes().mouse_mode, MouseMode::Click);
        let cell = pane.renderer.metrics();
        let origin = egui::pos2(TERMINAL_PADDING + 1.0, TERMINAL_PADDING + 1.0);
        let other = origin + egui::vec2(cell.width * 3.0, 0.0);
        let press = |pos: egui::Pos2, pressed: bool, shift: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers {
                shift,
                ..egui::Modifiers::NONE
            },
        };

        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(origin, true, false), press(origin, false, false)],
        );
        assert!(
            pane.selection.is_none() && !pane.core.has_selection(),
            "a click without Shift must stay a mouse report, not a local selection"
        );

        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(origin, true, true)],
        );
        let _ = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::PointerMoved(other)],
        );
        assert!(pane.core.has_selection(), "Shift+drag must select locally");
        let copied = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![press(other, false, true)],
        );
        assert!(copied.notice.as_deref().unwrap_or("").contains("copied"));
        pane.terminate(&mut log);
    }

    /// A remote transport that records every byte written to it.
    struct RecordingTransport(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl made_terminal::TerminalTransport for RecordingTransport {
        fn poll(&mut self) -> Option<made_terminal::PtyEvent> {
            None
        }
        fn write(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), PtyError> {
            Ok(())
        }
        fn status(&self) -> made_terminal::TransportStatus {
            made_terminal::TransportStatus::Connected
        }
        fn detach(&mut self) -> Result<(), PtyError> {
            Ok(())
        }
    }

    /// Cmd+click (Ctrl+click off macOS) on a link hands its URL to the pane
    /// and never reaches a mouse-reporting program; elsewhere, and without
    /// the modifier, clicks are reported as before. Holding the modifier over
    /// a link shows the pointing hand.
    #[test]
    fn a_command_click_on_a_link_asks_for_it_and_reaches_no_program() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::a_command_click_on_a_link_asks_for_it_and_reaches_no_program",
        ) {
            return;
        }
        let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut pane = TerminalPane::open_remote(remote_grok(), 24, 80);
        pane.attach_remote_transport(Box::new(RecordingTransport(written.clone())));
        pane.resume_input();
        pane.core
            .feed(b"\x1b[?1000h\x1b[?1006hsee https://example.com/x now");
        let ctx = terminal_context();
        let platform = made_platform::host_platform();
        let mut metrics = Metrics::new();
        let mut log = DiagnosticLog::new();
        let mut frame = |pane: &mut TerminalPane, events: Vec<egui::Event>| {
            run_terminal_frame_capture(&ctx, pane, &platform, &mut metrics, &mut log, events)
        };
        frame(&mut pane, Vec::new());
        frame(&mut pane, Vec::new());
        let cell = pane.renderer.metrics();
        let at = |col: usize| {
            egui::pos2(
                TERMINAL_PADDING + 1.0 + cell.width * (col as f32 + 0.5),
                TERMINAL_PADDING + 1.0 + cell.height * 0.5,
            )
        };
        let command = egui::Modifiers {
            command: true,
            mac_cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..egui::Modifiers::NONE
        };
        let button = |pos, pressed, modifiers| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };

        // Hovering the link with the modifier held shows the pointing hand.
        let hover = |pane: &mut TerminalPane, modifiers| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::PointerMoved(at(8)),
                ],
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, |ui| {
                pane.ui(
                    ui,
                    &platform,
                    &mut Metrics::new(),
                    &mut DiagnosticLog::new(),
                );
            });
            output.textures_delta.clear();
            output.platform_output.cursor_icon
        };
        assert_eq!(hover(&mut pane, command), egui::CursorIcon::PointingHand);
        assert_ne!(
            hover(&mut pane, egui::Modifiers::NONE),
            egui::CursorIcon::PointingHand
        );
        let (pressed, _) = frame(&mut pane, vec![button(at(8), true, command)]);
        assert_eq!(
            pressed.link_activated.as_deref(),
            Some("https://example.com/x")
        );
        let (released, _) = frame(&mut pane, vec![button(at(8), false, command)]);
        assert!(released.link_activated.is_none());
        assert!(
            written.lock().unwrap().is_empty(),
            "the program gets no report of the link click: {:?}",
            written.lock().unwrap()
        );
        assert!(!pane.has_selection());

        // Off the link, a Cmd+click is the program's as before.
        let (off, _) = frame(&mut pane, vec![button(at(1), true, command)]);
        frame(&mut pane, vec![button(at(1), false, command)]);
        assert!(off.link_activated.is_none());
        assert!(!written.lock().unwrap().is_empty());

        // Without the modifier a click on the link is the program's too.
        written.lock().unwrap().clear();
        let (plain, _) = frame(&mut pane, vec![button(at(8), true, egui::Modifiers::NONE)]);
        frame(&mut pane, vec![button(at(8), false, egui::Modifiers::NONE)]);
        assert!(plain.link_activated.is_none());
        assert!(!written.lock().unwrap().is_empty());

        // The card the click opens covers the grid before the button comes
        // up: that release is swallowed there, and the next plain click is
        // reported whole, press and release.
        frame(&mut pane, vec![button(at(8), true, command)]);
        pane.set_pointer_exclusion(Some(Rect::EVERYTHING));
        frame(&mut pane, vec![button(at(8), false, command)]);
        pane.set_pointer_exclusion(None);
        written.lock().unwrap().clear();
        frame(&mut pane, vec![button(at(1), true, egui::Modifiers::NONE)]);
        frame(&mut pane, vec![button(at(1), false, egui::Modifiers::NONE)]);
        let reported = String::from_utf8(written.lock().unwrap().clone()).unwrap();
        assert!(
            reported.contains('M') && reported.ends_with('m'),
            "press and release both reach the program: {reported:?}"
        );
    }

    /// A mouse-reporting terminal in the left 600px of the frame, with a
    /// widget of someone else in the strip to its right.
    struct PointerRig {
        ctx: egui::Context,
        pane: TerminalPane,
        written: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        metrics: Metrics,
        log: DiagnosticLog,
        cancel: bool,
    }

    impl PointerRig {
        const FOREIGN: egui::Rect = egui::Rect {
            min: egui::pos2(650.0, 10.0),
            max: egui::pos2(790.0, 40.0),
        };

        fn new(mouse_mode_sequence: &[u8]) -> Self {
            let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut pane = TerminalPane::open_remote(remote_grok(), 24, 80);
            pane.attach_remote_transport(Box::new(RecordingTransport(written.clone())));
            pane.resume_input();
            pane.core.feed(mouse_mode_sequence);
            let mut rig = Self {
                ctx: terminal_context(),
                pane,
                written,
                metrics: Metrics::new(),
                log: DiagnosticLog::new(),
                cancel: false,
            };
            rig.frame(Vec::new());
            rig.frame(Vec::new());
            rig
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                events,
                ..Default::default()
            };
            let platform = made_platform::host_platform();
            let Self {
                ctx,
                pane,
                metrics,
                log,
                cancel,
                ..
            } = self;
            let mut output = ctx.run_ui(raw, |ui| {
                // A focusable widget, like a tab: pressing it takes the focus.
                let foreign = ui.interact(
                    Self::FOREIGN,
                    egui::Id::unique("foreign-drag-source"),
                    Sense::click_and_drag(),
                );
                if foreign.is_pointer_button_down_on() {
                    foreign.request_focus();
                }
                let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 500.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                    pane.ui(ui, &platform, metrics, log)
                });
                if std::mem::take(cancel) {
                    ui.ctx().stop_dragging();
                }
            });
            output.textures_delta.clear();
        }

        fn button(&mut self, pos: egui::Pos2, pressed: bool) {
            self.frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }

        fn written(&self) -> Vec<u8> {
            self.written.lock().unwrap().clone()
        }

        fn terminal_focused(&self) -> bool {
            self.pane
                .focus_id()
                .is_some_and(|id| self.ctx.memory(|memory| memory.has_focus(id)))
        }
    }

    /// A drag that started on another widget and ends over the terminal is not
    /// the terminal's: no focus, and no stray release report in mouse mode.
    #[test]
    fn a_drag_of_another_widget_released_over_the_terminal_is_ignored() {
        for sequence in [&b"\x1b[?1000h"[..], &b"\x1b[?1003h"[..]] {
            for cancelled in [false, true] {
                let mut rig = PointerRig::new(sequence);
                let from = PointerRig::FOREIGN.center();
                let over = egui::pos2(200.0, 100.0);
                rig.frame(vec![egui::Event::PointerMoved(from)]);
                rig.button(from, true);
                rig.frame(vec![egui::Event::PointerMoved(over)]);
                if cancelled {
                    rig.cancel = true;
                    rig.frame(Vec::new());
                }
                rig.button(over, false);
                rig.frame(Vec::new());
                assert_eq!(
                    rig.written(),
                    Vec::<u8>::new(),
                    "{sequence:?} cancelled={cancelled}: no PTY bytes"
                );
                assert!(
                    !rig.terminal_focused(),
                    "{sequence:?} cancelled={cancelled}: focus did not move"
                );
                assert!(rig
                    .ctx
                    .memory(|memory| memory.has_focus(egui::Id::unique("foreign-drag-source"))));
            }
        }
    }

    /// A press whose release never arrives (the window lost focus mid-click)
    /// must not let a later foreign drag's release through.
    #[test]
    fn a_lost_release_does_not_let_a_foreign_release_through() {
        let mut rig = PointerRig::new(b"\x1b[?1000h");
        let inside = egui::pos2(TERMINAL_PADDING + 20.0, TERMINAL_PADDING + 10.0);
        rig.button(inside, true);
        let after_press = rig.written();
        // The window loses focus; the release is never delivered.
        rig.frame(vec![
            egui::Event::WindowFocused(false),
            egui::Event::PointerGone,
        ]);
        rig.frame(vec![egui::Event::WindowFocused(true)]);
        let from = PointerRig::FOREIGN.center();
        let over = egui::pos2(200.0, 100.0);
        rig.frame(vec![egui::Event::PointerMoved(from)]);
        rig.button(from, true);
        rig.frame(vec![egui::Event::PointerMoved(over)]);
        rig.cancel = true;
        rig.frame(Vec::new());
        rig.button(over, false);
        rig.frame(Vec::new());
        assert_eq!(rig.written(), after_press, "no stray release report");
    }

    /// The terminal's own presses, drags and releases still work, including a
    /// release outside the pane.
    #[test]
    fn the_terminals_own_pointer_events_still_report_and_select() {
        let mut rig = PointerRig::new(b"\x1b[?1000h");
        let inside = egui::pos2(TERMINAL_PADDING + 20.0, TERMINAL_PADDING + 10.0);
        rig.button(inside, true);
        assert!(rig.terminal_focused());
        let after_press = rig.written().len();
        assert!(after_press > 0, "the press is reported");
        rig.button(inside, false);
        assert!(rig.written().len() > after_press, "the release is reported");

        // Local selection (mouse mode off): a drag released outside the pane.
        let mut rig = PointerRig::new(b"hello world");
        rig.button(inside, true);
        rig.frame(vec![egui::Event::PointerMoved(
            inside + egui::vec2(60.0, 0.0),
        )]);
        assert!(rig.pane.selection.is_some() || rig.pane.core.has_selection());
        rig.button(egui::pos2(700.0, 300.0), false);
        assert!(!rig.pane.selecting, "the drag ended outside the pane");
        assert_eq!(rig.written(), Vec::<u8>::new());
    }

    #[derive(Clone)]
    struct TestClipboardState {
        text: Result<String, String>,
        image: Result<Option<ClipboardImage>, String>,
    }

    impl Default for TestClipboardState {
        fn default() -> Self {
            Self {
                text: Ok(String::new()),
                image: Ok(None),
            }
        }
    }

    struct TestClipboard {
        state: Arc<Mutex<TestClipboardState>>,
        fail_writes: bool,
    }

    impl Clipboard for TestClipboard {
        fn get_text(&mut self) -> Result<String, PlatformError> {
            self.state
                .lock()
                .unwrap()
                .text
                .clone()
                .map_err(PlatformError::message)
        }

        fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
            if self.fail_writes {
                return Err(PlatformError::message("test clipboard write failed"));
            }
            let mut state = self.state.lock().unwrap();
            state.text = Ok(text.to_owned());
            state.image = Ok(None);
            Ok(())
        }

        fn get_image(&mut self) -> Result<Option<ClipboardImage>, PlatformError> {
            self.state
                .lock()
                .unwrap()
                .image
                .clone()
                .map_err(PlatformError::message)
        }
    }

    struct TestPlatform {
        clipboard: Arc<Mutex<TestClipboardState>>,
        paths: AppPaths,
        writes: Arc<Mutex<Vec<u8>>>,
        /// What each spawned child prints.
        output: fn() -> Box<dyn Read + Send>,
        /// When set, the child's reader waits for this channel (a message, or
        /// the sender dropping) before it returns the first byte.
        output_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        clipboard_fault: ClipboardFault,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ClipboardFault {
        None,
        Unavailable,
        WriteFails,
    }

    impl Platform for TestPlatform {
        fn family(&self) -> PlatformFamily {
            PlatformFamily::current()
        }

        fn resolve_shell(&self, _requested: Option<&OsStr>) -> Result<ShellSpec, PlatformError> {
            Ok(ShellSpec::new("sh"))
        }

        fn environment(
            &self,
            _overrides: &[(OsString, OsString)],
            _removed: &[OsString],
        ) -> Environment {
            Environment::default()
        }

        fn app_paths(&self) -> Result<AppPaths, PlatformError> {
            Ok(self.paths.clone())
        }

        fn clipboard(&self) -> Result<Box<dyn Clipboard>, PlatformError> {
            if self.clipboard_fault == ClipboardFault::Unavailable {
                return Err(PlatformError::message("test clipboard unavailable"));
            }
            Ok(Box::new(TestClipboard {
                state: self.clipboard.clone(),
                fail_writes: self.clipboard_fault == ClipboardFault::WriteFails,
            }))
        }

        fn spawn_pty(&self, _request: &PtyRequest) -> Result<Box<dyn PtySession>, PlatformError> {
            Ok(Box::new(TestPtySession {
                writes: self.writes.clone(),
                output: self.output,
                gate: Mutex::new(self.output_gate.lock().unwrap().take()),
            }))
        }
    }

    struct TestPtySession {
        writes: Arc<Mutex<Vec<u8>>>,
        output: fn() -> Box<dyn Read + Send>,
        gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    /// A reader that waits for its gate before the first read.
    struct GatedReader {
        gate: Option<std::sync::mpsc::Receiver<()>>,
        inner: Box<dyn Read + Send>,
    }

    impl Read for GatedReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if let Some(gate) = self.gate.take() {
                // A message or the sender dropping, on a failed test, releases it.
                let _ = gate.recv();
            }
            self.inner.read(buffer)
        }
    }

    impl PtySession for TestPtySession {
        fn take_reader(&self) -> Result<Box<dyn Read + Send>, PlatformError> {
            let inner = (self.output)();
            Ok(match self.gate.lock().unwrap().take() {
                Some(gate) => Box::new(GatedReader {
                    gate: Some(gate),
                    inner,
                }),
                None => inner,
            })
        }

        fn take_writer(&self) -> Result<Box<dyn Write + Send>, PlatformError> {
            Ok(Box::new(TestPtyWriter {
                writes: self.writes.clone(),
            }))
        }

        fn resize(&self, _size: PtySize) -> Result<(), PlatformError> {
            Ok(())
        }

        fn size(&self) -> Result<PtySize, PlatformError> {
            Ok(PtySize::default())
        }

        fn try_wait(&self) -> Result<Option<ExitStatus>, PlatformError> {
            Ok(Some(ExitStatus {
                code: 0,
                signal: None,
            }))
        }

        fn kill(&self) -> Result<(), PlatformError> {
            Ok(())
        }

        fn pid(&self) -> Option<u32> {
            None
        }
    }

    struct TestPtyWriter {
        writes: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for TestPtyWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn test_app_paths(root: &Path) -> AppPaths {
        AppPaths {
            install_root: root.join("install"),
            resource_dir: root.join("install"),
            data_dir: root.join("data"),
            plugin_root: root.join("plugin"),
            plugin_dir: root.join("plugin").join("opencode-made"),
            shipped_plugins_dir: None,
            plugin_source: PluginDirSource::DevelopmentRepository,
            opencode_config_path: root.join("config").join("opencode").join("cli.json"),
            log_dir: root.join("log"),
            temp_dir: root.join("temp"),
        }
    }

    fn test_platform(temp: &tempfile::TempDir, clipboard: TestClipboardState) -> TestPlatform {
        TestPlatform {
            clipboard: Arc::new(Mutex::new(clipboard)),
            paths: test_app_paths(temp.path()),
            writes: Arc::new(Mutex::new(Vec::new())),
            output: || Box::new(io::empty()),
            output_gate: Mutex::new(None),
            clipboard_fault: ClipboardFault::None,
        }
    }

    fn spawn_test_pane(platform: &TestPlatform) -> TerminalPane {
        TerminalPane::spawn(
            platform,
            PtyOptions::new(&platform.paths.temp_dir).with_size(PtySize { rows: 24, cols: 80 }),
        )
        .expect("spawn test PTY")
    }

    fn test_image(width: u32, height: u32) -> ClipboardImage {
        ClipboardImage::new(width, height, vec![0xA5; (width * height * 4) as usize])
            .expect("valid test image")
    }

    fn wait_for_writes(platform: &TestPlatform, done: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let writes = platform.writes.lock().unwrap().clone();
            if done(&writes) {
                return writes;
            }
            assert!(
                Instant::now() < deadline,
                "test PTY writes did not arrive: {writes:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn paste_shortcuts_route_native_and_path_modes() {
        let encoder = InputEncoder::new(InputModes::default());
        let ctrl_shift = egui::Modifiers {
            shift: true,
            ..ctrl()
        };
        let cmd_shift = egui::Modifiers {
            shift: true,
            ..cmd()
        };

        assert_eq!(
            route_key(Key::V, ctrl(), &encoder, false),
            KeyRoute::PasteClipboard
        );
        assert_eq!(
            route_key(Key::V, cmd(), &encoder, false),
            KeyRoute::PasteClipboard
        );
        assert_eq!(
            route_key(Key::V, ctrl_shift, &encoder, false),
            KeyRoute::PasteClipboardPath
        );
        assert_eq!(
            route_key(Key::V, cmd_shift, &encoder, false),
            KeyRoute::PasteClipboardPath
        );
    }

    #[test]
    fn native_image_paste_forwards_ctrl_v_without_a_notice() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::native_image_paste_forwards_ctrl_v_without_a_notice",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(
            &temp,
            TestClipboardState {
                text: Ok("must not be pasted".to_owned()),
                image: Ok(Some(test_image(2, 2))),
            },
        );
        let mut pane = spawn_test_pane(&platform);
        let mut log = DiagnosticLog::new();

        for count in 1..=2 {
            assert!(pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Native));
            let writes = wait_for_writes(&platform, |writes| writes.len() >= count);
            assert_eq!(writes, vec![0x16; count]);
            assert!(
                !writes
                    .windows(b"must not be pasted".len())
                    .any(|window| window == b"must not be pasted"),
                "image paste must not fall through to the text payload"
            );
            assert!(
                pane.input_notice.is_none(),
                "native image paste must not show a notice"
            );
        }
        pane.terminate(&mut log);
    }

    #[test]
    fn local_osc52_copy_reaches_the_clipboard() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::local_osc52_copy_reaches_the_clipboard",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let mut platform = test_platform(&temp, TestClipboardState::default());
        platform.output = || {
            Box::new(io::Cursor::new(
                b"\x1b]52;c;bG9jYWwgdHVpIGNvcHk=\x07".to_vec(),
            ))
        };
        let mut pane = spawn_test_pane(&platform);
        let ctx = egui::Context::default();
        let mut log = DiagnosticLog::new();
        let copied = || platform.clipboard.lock().unwrap().text.clone();

        let deadline = Instant::now() + Duration::from_secs(2);
        while copied().as_deref() != Ok("local tui copy") && Instant::now() < deadline {
            pane.pump(&mut log);
            pane.apply_clipboard_store(&platform, &ctx, &mut log);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(copied().as_deref(), Ok("local tui copy"));
        assert!(
            platform.writes.lock().unwrap().is_empty(),
            "no OSC 52 reply"
        );
        pane.terminate(&mut log);
    }

    /// Output the child printed before it exited, still on its way through the
    /// reader thread when the exit is recorded, is not lost: the pane reports
    /// the exit only once that output has arrived.
    #[test]
    fn output_in_flight_when_the_child_exits_still_reaches_the_terminal() {
        let temp = tempfile::tempdir().unwrap();
        let mut platform = test_platform(&temp, TestClipboardState::default());
        platform.output = || {
            Box::new(io::Cursor::new(
                b"\x1b]52;c;bG9jYWwgdHVpIGNvcHk=\x07".to_vec(),
            ))
        };
        let (release, gate) = std::sync::mpsc::channel();
        *platform.output_gate.lock().unwrap() = Some(gate);
        // The test child exits at once; a stall of the test thread must not
        // turn the wait for the held output into the ceiling.
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(&platform.paths.temp_dir)
                .with_size(PtySize { rows: 24, cols: 80 })
                .with_exit_output_ceiling(Duration::from_secs(3600)),
        )
        .expect("spawn test PTY");
        let ctx = egui::Context::default();
        let mut log = DiagnosticLog::new();
        // Wait until the exit is recorded while the reader still holds the
        // output back.
        pane.pty
            .as_ref()
            .expect("a local child")
            .wait_timeout(Some(Duration::from_secs(30)))
            .expect("the child exits");
        pane.pump(&mut log);
        assert!(
            pane.exit.is_none(),
            "the exit must wait for the output still in flight"
        );

        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let copied = || platform.clipboard.lock().unwrap().text.clone();
        while copied().as_deref() != Ok("local tui copy") || pane.exit.is_none() {
            assert!(Instant::now() < deadline, "output or exit never arrived");
            pane.pump(&mut log);
            pane.apply_clipboard_store(&platform, &ctx, &mut log);
            std::thread::sleep(Duration::from_millis(2));
        }
        pane.terminate(&mut log);
    }

    #[test]
    fn path_image_paste_writes_a_bracketed_absolute_png_path() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::path_image_paste_writes_a_bracketed_absolute_png_path",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(
            &temp,
            TestClipboardState {
                text: Ok("must not be pasted".to_owned()),
                image: Ok(Some(test_image(3, 2))),
            },
        );
        let mut pane = spawn_test_pane(&platform);
        pane.encoder.set_modes(InputModes {
            bracketed_paste: true,
            ..InputModes::default()
        });
        let mut log = DiagnosticLog::new();

        assert!(pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Path));
        let writes = wait_for_writes(&platform, |writes| writes.ends_with(b"\x1b[201~"));
        assert!(writes.starts_with(b"\x1b[200~"), "writes: {writes:?}");
        let payload = &writes[b"\x1b[200~".len()..writes.len() - b"\x1b[201~".len()];
        let path_text = std::str::from_utf8(payload).expect("UTF-8 pasted path");
        assert!(!path_text.contains("must not be pasted"));
        let path = PathBuf::from(path_text);
        assert!(path.is_absolute(), "pasted path must be absolute: {path:?}");
        assert!(
            path.starts_with(&platform.paths.temp_dir),
            "the image must stay under the app temp directory: {path:?}"
        );
        let png = std::fs::read(&path).expect("saved clipboard image");
        assert!(
            png.starts_with(b"\x89PNG\r\n\x1a\n"),
            "the saved fallback file must be a PNG"
        );
        assert!(pane.input_notice.is_none());
        pane.terminate(&mut log);
    }

    #[test]
    fn text_only_clipboard_still_pastes_text_in_both_modes() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::text_only_clipboard_still_pastes_text_in_both_modes",
        ) {
            return;
        }
        for mode in [PasteMode::Native, PasteMode::Path] {
            let temp = tempfile::tempdir().unwrap();
            let platform = test_platform(
                &temp,
                TestClipboardState {
                    text: Ok("clipboard text".to_owned()),
                    image: Ok(None),
                },
            );
            let mut pane = spawn_test_pane(&platform);
            let mut log = DiagnosticLog::new();

            assert!(pane.paste_clipboard_with_mode(&platform, &mut log, mode));
            let writes = wait_for_writes(&platform, |writes| !writes.is_empty());
            assert_eq!(writes, b"clipboard text");
            assert!(pane.input_notice.is_none());
            pane.terminate(&mut log);
        }
    }

    #[test]
    fn image_read_failure_falls_back_to_readable_text() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::image_read_failure_falls_back_to_readable_text",
        ) {
            return;
        }
        for mode in [PasteMode::Native, PasteMode::Path] {
            let temp = tempfile::tempdir().unwrap();
            let platform = test_platform(
                &temp,
                TestClipboardState {
                    text: Ok("fallback text".to_owned()),
                    image: Err("image read failed".to_owned()),
                },
            );
            let mut pane = spawn_test_pane(&platform);
            let mut log = DiagnosticLog::new();

            assert!(pane.paste_clipboard_with_mode(&platform, &mut log, mode));
            let writes = wait_for_writes(&platform, |writes| !writes.is_empty());
            assert_eq!(writes, b"fallback text");
            assert!(pane.input_notice.is_none());
            pane.terminate(&mut log);
        }
    }

    #[test]
    fn path_fallback_refuses_an_oversized_image_without_writing() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::path_fallback_refuses_an_oversized_image_without_writing",
        ) {
            return;
        }
        let oversize = ClipboardImage::new(MAX_CLIPBOARD_IMAGE_SIDE + 1, 1, vec![0; 4])
            .expect_err("the test image must exceed the side limit")
            .to_string();
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(
            &temp,
            TestClipboardState {
                text: Ok(String::new()),
                image: Err(oversize),
            },
        );
        let mut pane = spawn_test_pane(&platform);
        let mut log = DiagnosticLog::new();

        assert!(!pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Path));
        let notice = pane.input_notice.take().expect("oversized image notice");
        assert!(notice.contains("nothing was pasted"), "notice: {notice}");
        assert!(platform.writes.lock().unwrap().is_empty());
        assert!(
            !platform.paths.temp_dir.join("clipboard-images").exists(),
            "an oversized image must not create the private image directory"
        );
        pane.terminate(&mut log);
    }

    #[test]
    fn empty_and_unreadable_clipboards_show_a_notice_without_panicking() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::empty_and_unreadable_clipboards_show_a_notice_without_panicking",
        ) {
            return;
        }
        for mode in [PasteMode::Native, PasteMode::Path] {
            let temp = tempfile::tempdir().unwrap();
            let platform = test_platform(&temp, TestClipboardState::default());
            let mut pane = spawn_test_pane(&platform);
            let mut log = DiagnosticLog::new();

            assert!(!pane.paste_clipboard_with_mode(&platform, &mut log, mode));
            let notice = pane.input_notice.take().expect("empty clipboard notice");
            assert!(
                notice.contains("Clipboard has no readable text or image"),
                "notice: {notice}"
            );
            assert!(platform.writes.lock().unwrap().is_empty());
            pane.terminate(&mut log);
        }

        for mode in [PasteMode::Native, PasteMode::Path] {
            let temp = tempfile::tempdir().unwrap();
            let platform = test_platform(
                &temp,
                TestClipboardState {
                    text: Err("text read failed".to_owned()),
                    image: Err("image read failed".to_owned()),
                },
            );
            let mut pane = spawn_test_pane(&platform);
            let mut log = DiagnosticLog::new();

            let _ = pane.paste_clipboard_with_mode(&platform, &mut log, mode);
            let notice = pane
                .input_notice
                .take()
                .expect("unreadable clipboard notice");
            assert!(
                notice.contains("Clipboard has no readable text or image"),
                "notice: {notice}"
            );
            if mode == PasteMode::Native {
                let writes = wait_for_writes(&platform, |writes| !writes.is_empty());
                assert_eq!(writes, vec![0x16]);
            } else {
                assert!(platform.writes.lock().unwrap().is_empty());
            }
            pane.terminate(&mut log);
        }
    }

    /// Spawn a pane whose grid only ever receives what the test feeds it.
    ///
    /// A real shell draws its startup output and prompt on its own schedule,
    /// and that output lands in the same grid the test selects from. Whether
    /// it reaches the grid before or after the test feeds its own text depends
    /// on runner load, and it can leave the selected cells blank (macOS bash
    /// starts with an empty line before its zsh notice) or overwrite them. On
    /// unix a silent child removes the race: once its whole marker reaches the
    /// pane it has disabled echo and will never write to the grid again, so
    /// the marker is cleared and the cursor homed before the test feeds text.
    fn spawn_quiet_pane(
        platform: &dyn made_platform::Platform,
        dir: &std::path::Path,
        log: &mut DiagnosticLog,
    ) -> TerminalPane {
        let mut options =
            PtyOptions::new(dir).with_size(made_platform::PtySize { rows: 24, cols: 80 });
        if cfg!(unix) {
            options = options
                .with_shell("/bin/sh")
                .with_args(["-c", "stty -echo; printf ready; exec sleep 30"]);
        }
        let mut pane = TerminalPane::spawn(platform, options).expect("spawn test child");
        if cfg!(unix) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !pane.screen_text().contains("ready") {
                assert!(Instant::now() < deadline, "the quiet child never started");
                let _ = pane.pump(log);
                std::thread::sleep(Duration::from_millis(2));
            }
            // ED 2 moves the screen into scrollback, which a taller first
            // frame would pull back into view, so ED 3 drops it too.
            pane.core.feed(b"\x1b[2J\x1b[3J\x1b[H");
        }
        pane
    }

    /// A headless context with the terminal font family installed, as
    /// `theme::install` does for the app.
    fn terminal_context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::render::install_terminal_font(&ctx);
        ctx
    }

    fn run_terminal_frame(
        ctx: &egui::Context,
        pane: &mut TerminalPane,
        platform: &dyn made_platform::Platform,
        metrics: &mut Metrics,
        log: &mut DiagnosticLog,
        events: Vec<egui::Event>,
    ) -> TerminalUiOutput {
        run_terminal_frame_capture(ctx, pane, platform, metrics, log, events).0
    }

    fn run_terminal_frame_capture(
        ctx: &egui::Context,
        pane: &mut TerminalPane,
        platform: &dyn made_platform::Platform,
        metrics: &mut Metrics,
        log: &mut DiagnosticLog,
        events: Vec<egui::Event>,
    ) -> (TerminalUiOutput, egui::FullOutput) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 500.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = None;
        let mut frame = ctx.run_ui(raw, |ui| {
            output = Some(pane.ui(ui, platform, metrics, log));
        });
        frame.textures_delta.clear();
        (output.expect("terminal rendered"), frame)
    }

    #[cfg(unix)]
    fn frame_text(output: &egui::FullOutput) -> String {
        fn visit(shape: &egui::Shape, text: &mut String) {
            match shape {
                egui::Shape::Text(shape) => {
                    text.push_str(&shape.galley.job.text);
                    text.push('\n');
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, text)),
                _ => {}
            }
        }
        let mut text = String::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, &mut text);
        }
        text
    }

    /// Render a pane whose stand-in child runs `script`, once its output
    /// closed, then again once its exit is recorded.
    #[cfg(unix)]
    fn exit_frames(script: &str, target: TerminalTarget) -> (String, String) {
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path())
                .with_shell("/bin/sh")
                .with_args(["-c", script]),
        )
        .expect("spawn the stand-in")
        .with_target(target);
        let ctx = egui::Context::default();
        let mut metrics = Metrics::new();
        let mut log = DiagnosticLog::new();
        let mut render = |pane: &mut TerminalPane| {
            let (_, frame) = run_terminal_frame_capture(
                &ctx,
                pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
            frame_text(&frame)
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut pump_log = DiagnosticLog::new();
        while !pane.eof && pane.exit.is_none() && Instant::now() < deadline {
            pane.pump(&mut pump_log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let closed = render(&mut pane);
        while pane.exit.is_none() && Instant::now() < deadline {
            pane.pump(&mut pump_log);
            std::thread::sleep(Duration::from_millis(5));
        }
        let exited = render(&mut pane);
        pane.terminate(&mut pump_log);
        (closed, exited)
    }

    /// The restart button is one line, as wide as its label, and stays inside
    /// the exit banner at wide and compact widths.
    #[cfg(unix)]
    #[test]
    fn the_exit_banner_button_is_one_line_inside_the_card() {
        fn rects(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Rect(rect) => out.push(rect.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| rects(shape, out)),
                _ => {}
            }
        }
        fn rows(shape: &egui::Shape, label: &str) -> Option<usize> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.galley.rows.len())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| rows(shape, label)),
                _ => None,
            }
        }
        let target = TerminalTarget::RemoteClaude {
            authority: made_remote::protocol::AuthorityId([7; 16]),
        };
        let label = target.restart_label();
        for width in [420.0, 800.0, 1400.0] {
            let temp = tempfile::tempdir().unwrap();
            let platform = made_platform::host_platform();
            let mut pane = TerminalPane::spawn(
                &platform,
                PtyOptions::new(temp.path())
                    .with_shell("/bin/sh")
                    .with_args(["-c", "exit 3"]),
            )
            .expect("spawn the stand-in")
            .with_target(target);
            let ctx = egui::Context::default();
            let mut metrics = Metrics::new();
            let mut log = DiagnosticLog::new();
            let mut pump_log = DiagnosticLog::new();
            let deadline = Instant::now() + Duration::from_secs(10);
            while pane.exit.is_none() && Instant::now() < deadline {
                pane.pump(&mut pump_log);
                std::thread::sleep(Duration::from_millis(5));
            }
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 500.0),
                )),
                ..Default::default()
            };
            let mut frame = ctx.run_ui(raw, |ui| {
                pane.ui(ui, &platform, &mut metrics, &mut log);
            });
            frame.textures_delta.clear();
            pane.terminate(&mut pump_log);
            let mut shapes = Vec::new();
            for clipped in &frame.shapes {
                rects(&clipped.shape, &mut shapes);
            }
            let card = shapes
                .iter()
                .find(|shape| {
                    shape.fill == crate::theme::BG_ELEVATED
                        && shape.stroke.color == crate::theme::WARNING
                })
                .unwrap_or_else(|| panic!("{width}: the exit banner"))
                .rect;
            let button = shapes
                .iter()
                .find(|shape| shape.fill == crate::theme::WARNING_TINT)
                .unwrap_or_else(|| panic!("{width}: the restart button"))
                .rect;
            assert!(
                card.contains_rect(button),
                "{width}: button {button:?} inside card {card:?}"
            );
            let lines = frame
                .shapes
                .iter()
                .find_map(|clipped| rows(&clipped.shape, &label))
                .expect("the label is painted");
            assert_eq!(lines, 1, "{width}: the label stays on one line");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_clean_exit_never_paints_the_exit_banner() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::a_clean_exit_never_paints_the_exit_banner",
        ) {
            return;
        }
        for target in [
            TerminalTarget::Shell,
            TerminalTarget::Tui(crate::integrations::CLAUDE_CODE),
        ] {
            let (closed, exited) = exit_frames("printf 'bye\\n'; exit 0", target);
            for text in [closed, exited] {
                for banner in ["exited", "output closed", "Restart"] {
                    assert!(!text.contains(banner), "{target:?}: {text}");
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_unclean_exit_paints_the_exit_banner() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::an_unclean_exit_paints_the_exit_banner",
        ) {
            return;
        }
        let (_, exited) = exit_frames("exit 3", TerminalTarget::Shell);
        assert!(exited.contains("Shell exited (exit code 3)."), "{exited}");
        assert!(exited.contains("Restart shell"), "{exited}");
        let (_, exited) = exit_frames(
            "kill -9 $$",
            TerminalTarget::Tui(crate::integrations::CLAUDE_CODE),
        );
        assert!(exited.contains("Claude Code exited ("), "{exited}");
        assert!(exited.contains("Restart Claude Code"), "{exited}");
    }

    fn has_large_rect_fill(output: &egui::FullOutput, fill: egui::Color32) -> bool {
        fn visit(shape: &egui::Shape, fill: egui::Color32, found: &mut bool) {
            match shape {
                egui::Shape::Rect(rect) if rect.fill == fill => {
                    if rect.rect.width() * rect.rect.height() > 100_000.0 {
                        *found = true;
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, fill, found);
                    }
                }
                _ => {}
            }
        }
        let mut found = false;
        for clipped in &output.shapes {
            visit(&clipped.shape, fill, &mut found);
        }
        found
    }

    #[test]
    fn terminal_body_surface_switches_with_alternate_screen() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::terminal_body_surface_switches_with_alternate_screen",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path()).with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .unwrap();
        let mut log = DiagnosticLog::new();
        let mut metrics = Metrics::new();
        let ctx = terminal_context();

        let (_, primary) = run_terminal_frame_capture(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        assert!(
            !pane.alternate_screen(),
            "shell starts on the primary screen"
        );
        assert!(
            !has_large_rect_fill(&primary, crate::theme::BG_TERMINAL_GLASS),
            "primary-screen body must not add a second glass layer"
        );
        assert!(
            !has_large_rect_fill(&primary, crate::theme::BG_TERMINAL),
            "primary-screen body must not paint the opaque terminal fill"
        );

        pane.core.feed(b"\x1b[?1049h");
        assert!(pane.alternate_screen(), "ALT_SCREEN must be active");
        let (_, alternate) = run_terminal_frame_capture(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        assert!(
            !has_large_rect_fill(&alternate, crate::theme::BG_TERMINAL_GLASS),
            "alternate-screen body must not paint the glass fill"
        );
        assert!(
            !has_large_rect_fill(&alternate, crate::theme::BG_TERMINAL),
            "alternate-screen body must not paint a square over the rounded card fill"
        );

        pane.core.feed(b"\x1b[?1049l");
        assert!(
            !pane.alternate_screen(),
            "leaving ALT_SCREEN restores the primary screen"
        );
        let (_, restored) = run_terminal_frame_capture(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        assert!(
            !has_large_rect_fill(&restored, crate::theme::BG_TERMINAL_GLASS),
            "the restored primary body must not add a glass layer"
        );
        assert!(
            !has_large_rect_fill(&restored, crate::theme::BG_TERMINAL),
            "the restored primary body must not paint the opaque terminal fill"
        );

        pane.terminate(&mut log);
    }

    #[test]
    fn terminal_focus_locks_navigation_keys_and_f6_requests_focus_exit() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::terminal_focus_locks_navigation_keys_and_f6_requests_focus_exit",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(
            &platform,
            PtyOptions::new(temp.path()).with_size(made_platform::PtySize { rows: 24, cols: 80 }),
        )
        .unwrap();
        let mut log = DiagnosticLog::new();
        let mut metrics = Metrics::new();
        let ctx = terminal_context();
        for _ in 0..3 {
            let _ = run_terminal_frame(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
        }
        let term_id = pane.focus_id().expect("terminal focus id");
        assert!(pane.is_focused());
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(term_id));

        for key in [egui::Key::Tab, egui::Key::ArrowDown, egui::Key::Escape] {
            let output = run_terminal_frame(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(
                output.input_sent,
                "{key:?} should still be encoded for the child"
            );
            assert_eq!(
                ctx.memory(|memory| memory.focused()),
                Some(term_id),
                "{key:?} must not move egui focus off the terminal"
            );
            assert!(pane.is_focused());
        }

        let output = run_terminal_frame(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            vec![egui::Event::Key {
                key: egui::Key::F6,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(output.focus_exit_requested);
        assert!(!output.input_sent, "F6 must not be encoded for the child");
        pane.terminate(&mut log);
    }

    #[test]
    fn hiding_a_terminal_resets_drag_focus_and_ime_without_touching_its_process() {
        if crate::isolated_home::isolated("terminal_view::tests::hiding_a_terminal_resets_drag_focus_and_ime_without_touching_its_process") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(&platform, PtyOptions::new(temp.path())).unwrap();
        let pid = pane.pid();
        let ctx = terminal_context();
        let id = egui::Id::unique("owned-terminal-focus");
        ctx.memory_mut(|memory| memory.request_focus(id));
        pane.focus_id = Some(id);
        pane.focused = true;
        pane.selecting = true;
        pane.mouse_button_down = Some(MouseButton::Left);
        pane.ime.apply(ImeEvent::Preedit("unfinished".to_owned()));
        pane.ime_preedit = "unfinished".to_owned();
        pane.set_visible(false);
        let mut log = DiagnosticLog::new();
        pane.sync_visibility(&ctx, &mut log);
        assert!(!pane.focused);
        assert!(!pane.selecting);
        assert!(pane.mouse_button_down.is_none());
        assert!(!pane.ime.is_composing());
        assert!(pane.ime_preedit.is_empty());
        assert_ne!(ctx.memory(|memory| memory.focused()), Some(id));
        assert_eq!(pane.pid(), pid);
        assert!(pane.is_running());
        pane.set_visible(true);
        assert!(pane.focus_on_next_frame);
        assert_eq!(pane.grid_paint_count(), 0);
        pane.terminate(&mut log);
    }

    #[test]
    fn only_a_focused_drawn_terminal_requests_ime() {
        if crate::isolated_home::isolated(
            "terminal_view::tests::only_a_focused_drawn_terminal_requests_ime",
        ) {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let platform = made_platform::host_platform();
        let mut pane = TerminalPane::spawn(&platform, PtyOptions::new(temp.path())).unwrap();
        let mut log = DiagnosticLog::new();
        let mut metrics = Metrics::new();
        let ctx = terminal_context();
        for _ in 0..3 {
            let (_, frame) = run_terminal_frame_capture(
                &ctx,
                &mut pane,
                &platform,
                &mut metrics,
                &mut log,
                Vec::new(),
            );
            assert!(pane.is_focused());
            let ime = frame
                .platform_output
                .ime
                .expect("a focused terminal requests IME every frame");
            assert_eq!(ime.purpose, egui::IMEPurpose::Terminal);
            assert!(ime.rect.contains_rect(ime.cursor_rect), "{ime:?}");
            assert!(ime.cursor_rect.width() > 0.0 && ime.cursor_rect.height() > 0.0);
        }

        // Drawn but unfocused: the window lost focus, or another widget holds
        // egui focus. Either way the terminal must not request IME.
        let other = egui::Id::unique("ime-test-other-widget");
        for (window_focused, other_focused) in [(false, false), (true, true)] {
            if other_focused {
                ctx.memory_mut(|memory| memory.request_focus(other));
            }
            let mut raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .focused = Some(window_focused);
            let mut frame = ctx.run_ui(raw, |ui| {
                let _ = pane.ui(ui, &platform, &mut metrics, &mut log);
                ui.interact(
                    Rect::from_min_size(egui::Pos2::ZERO, Vec2::splat(4.0)),
                    other,
                    Sense::click(),
                );
            });
            frame.textures_delta.clear();
            assert!(!pane.is_focused(), "window_focused={window_focused}");
            if other_focused {
                assert_eq!(ctx.memory(|memory| memory.focused()), Some(other));
            }
            assert!(
                frame.platform_output.ime.is_none(),
                "window_focused={window_focused} other_focused={other_focused}"
            );
        }

        pane.set_visible(false);
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| {
            pane.sync_visibility(ui.ctx(), &mut log);
        });
        frame.textures_delta.clear();
        assert!(!pane.is_focused());
        assert!(frame.platform_output.ime.is_none());
        pane.terminate(&mut log);
    }

    #[test]
    fn terminal_scrollbar_fades_thumb_only_and_reveals_track_on_bar_hover() {
        let pane = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 500.0));
        let track = scrollbar_track_rect(pane);
        assert_eq!(track.width(), SCROLLBAR_WIDTH);
        assert_eq!(track.width(), 8.0);
        assert_eq!(track.right(), pane.right() - 1.0 - SCROLLBAR_EDGE_GAP);
        assert!(
            pane.right() - track.right() > 1.0,
            "scrollbar must not sit flush with the card border"
        );
        assert_eq!(track.height(), 500.0 - 2.0 * TERMINAL_PADDING);

        let (track, thumb) = scrollbar_paint(0.0, false);
        assert_eq!(track.a(), 0);
        assert_eq!(thumb.a(), 0);

        let (track, thumb) = scrollbar_paint(0.5, false);
        let rest = crate::theme::SCROLL_THUMB.to_srgba_unmultiplied();
        assert_eq!(
            track.a(),
            0,
            "pane hover must paint only the thumb, not a full-height track"
        );
        assert!(thumb.a() > 0);
        let thumb_rgb = thumb.to_srgba_unmultiplied();
        assert!(
            thumb_rgb[0].abs_diff(rest[0]) <= 1
                && thumb_rgb[1].abs_diff(rest[1]) <= 1
                && thumb_rgb[2].abs_diff(rest[2]) <= 1,
            "rest thumb must use SCROLL_THUMB: {thumb_rgb:?} vs {rest:?}"
        );

        let (hot_track, hot_thumb) = scrollbar_paint(1.0, true);
        assert!(
            hot_track.a() > 0,
            "bar hover/drag may reveal the faint track"
        );
        let hover = crate::theme::SCROLL_THUMB_HOVER.to_srgba_unmultiplied();
        let hot_rgb = hot_thumb.to_srgba_unmultiplied();
        assert!(
            hot_rgb[0].abs_diff(hover[0]) <= 1
                && hot_rgb[1].abs_diff(hover[1]) <= 1
                && hot_rgb[2].abs_diff(hover[2]) <= 1,
            "bar hover must use SCROLL_THUMB_HOVER: {hot_rgb:?} vs {hover:?}"
        );
        let (_, same_fade_hot) = scrollbar_paint(0.5, true);
        assert_eq!(same_fade_hot.a(), thumb.a());
        assert_ne!(
            same_fade_hot.to_srgba_unmultiplied(),
            thumb.to_srgba_unmultiplied(),
            "bar hover must strengthen the color at the same fade"
        );
        assert!(
            scrollbar_thumb_width(SCROLLBAR_WIDTH, true)
                > scrollbar_thumb_width(SCROLLBAR_WIDTH, false)
        );
    }

    #[test]
    fn alternate_screen_inset_is_uniform_and_drops_the_scrollbar_reservation() {
        let pane = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 500.0));
        let metrics = CellMetrics::new(7.8, 16.0);
        for radius in [8.0_f32, 10.0] {
            let inset = crate::render::alternate_screen_inset(radius);
            assert!(
                inset < TERMINAL_PADDING,
                "alternate inset {inset} must be smaller than primary padding"
            );
            let inner = radius - 1.0;
            let corner_distance = (radius - inset) * std::f32::consts::SQRT_2;
            assert!(
                corner_distance < inner,
                "cell corner must clear the inside stroke at radius {radius}"
            );
            let alternate = crate::render::terminal_content_layout(pane, metrics, true, radius);
            let primary = crate::render::terminal_content_layout(pane, metrics, false, radius);
            assert!(
                (alternate.content.left() - inset).abs() < 0.01,
                "left inset must be the uniform minimum"
            );
            assert!(
                (pane.right() - alternate.content.right() - inset).abs() < 0.01,
                "right inset must match the left inset, with no scrollbar reservation"
            );
            assert!(
                (alternate.content.top() - inset).abs() < 0.01
                    && (pane.bottom() - alternate.content.bottom() - inset).abs() < 0.01
            );
            let used = metrics.pixel_size(alternate.size);
            let left_spare = alternate.origin.x - alternate.content.left();
            let right_spare = alternate.content.right() - (alternate.origin.x + used.x);
            let top_spare = alternate.origin.y - alternate.content.top();
            let bottom_spare = alternate.content.bottom() - (alternate.origin.y + used.y);
            assert!((left_spare - right_spare).abs() < 0.01);
            assert!((top_spare - bottom_spare).abs() < 0.01);
            assert!(left_spare >= 0.0 && top_spare >= 0.0);
            assert!(
                (primary.content.left() - TERMINAL_PADDING).abs() < 0.01
                    && (pane.right()
                        - primary.content.right()
                        - TERMINAL_PADDING
                        - SCROLLBAR_WIDTH)
                        .abs()
                        < 0.01,
                "primary screen must keep the 8px padding and scrollbar reservation"
            );
            assert!(alternate.size.cols >= primary.size.cols);
            assert_eq!(primary.origin, primary.content.min);
        }
    }

    struct SharedTransport {
        writes: Arc<Mutex<Vec<u8>>>,
        resized: Arc<Mutex<Option<(u16, u16)>>>,
    }

    impl made_terminal::TerminalTransport for SharedTransport {
        fn poll(&mut self) -> Option<made_terminal::PtyEvent> {
            None
        }
        fn write(&mut self, bytes: &[u8]) -> Result<(), PtyError> {
            self.writes.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        fn resize(&mut self, rows: u16, cols: u16) -> Result<(), PtyError> {
            *self.resized.lock().unwrap() = Some((rows, cols));
            Ok(())
        }
        fn status(&self) -> made_terminal::TransportStatus {
            made_terminal::TransportStatus::Connected
        }
        fn detach(&mut self) -> Result<(), PtyError> {
            Ok(())
        }
    }

    #[test]
    fn remote_pane_pauses_input_resizes_transport_and_uploads_both_image_chords() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let resized = Arc::new(Mutex::new(None));
        let mut pane = TerminalPane::open_remote(
            crate::tui::TerminalTarget::RemoteShell {
                authority: made_remote::protocol::AuthorityId([7; 16]),
            },
            24,
            80,
        );
        let mut log = DiagnosticLog::new();
        pane.send_key(
            made_terminal::Key::Char('a'),
            made_terminal::Modifiers::NONE,
            &mut log,
        );
        assert!(pane.input_paused());
        pane.attach_remote_transport(Box::new(SharedTransport {
            writes: writes.clone(),
            resized: resized.clone(),
        }));
        pane.apply_resnapshot(b"\x1b[?1000h\x1b[?1049hready");
        pane.send_key(
            made_terminal::Key::Char('b'),
            made_terminal::Modifiers::NONE,
            &mut log,
        );
        assert!(writes.lock().unwrap().is_empty());
        pane.resume_input();
        pane.resize(30, 100, &mut log);
        assert_eq!(*resized.lock().unwrap(), Some((30, 100)));
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(
            &temp,
            TestClipboardState {
                text: Ok("also text".to_owned()),
                image: Ok(Some(test_image(1, 1))),
            },
        );
        assert!(pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Native));
        let first = pane
            .take_pending_image()
            .expect("native chord queues a PNG");
        assert!(first.starts_with(b"\x89PNG"));
        assert!(pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Path));
        let second = pane.take_pending_image().expect("path chord queues a PNG");
        assert!(second.starts_with(b"\x89PNG"));
        assert!(!writes.lock().unwrap().contains(&0x16));
    }

    #[test]
    fn an_image_pasted_while_input_notices_are_off_leaves_no_notice() {
        let mut pane = remote_test_pane();
        let mut log = DiagnosticLog::new();
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(
            &temp,
            TestClipboardState {
                text: Ok(String::new()),
                image: Ok(Some(test_image(1, 1))),
            },
        );
        assert!(pane.input_paused());
        pane.set_input_notices(false);
        assert!(!pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Native));
        assert!(!pane.has_input_notice());
        assert!(pane.take_pending_image().is_none());
        // With the notices back on, the refusal says so, as before.
        pane.set_input_notices(true);
        assert!(!pane.paste_clipboard_with_mode(&platform, &mut log, PasteMode::Native));
        assert!(pane.has_input_notice());
    }

    #[test]
    fn remote_osc52_copy_reaches_the_host_clipboard() {
        let mut pane = TerminalPane::open_remote(
            crate::tui::TerminalTarget::RemoteShell {
                authority: made_remote::protocol::AuthorityId([7; 16]),
            },
            24,
            80,
        );
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(&temp, TestClipboardState::default());
        let ctx = egui::Context::default();
        let mut log = DiagnosticLog::new();

        pane.feed_remote_output(b"\x1b]52;c;cmVtb3RlIHR1aSBjb3B5\x1b\\");
        pane.apply_clipboard_store(&platform, &ctx, &mut log);
        assert_eq!(
            platform.clipboard.lock().unwrap().text.as_deref(),
            Ok("remote tui copy")
        );
    }

    fn remote_test_pane() -> TerminalPane {
        TerminalPane::open_remote(
            crate::tui::TerminalTarget::RemoteShell {
                authority: made_remote::protocol::AuthorityId([7; 16]),
            },
            24,
            80,
        )
    }

    #[test]
    fn osc52_store_survives_a_following_resnapshot() {
        let mut pane = remote_test_pane();
        let temp = tempfile::tempdir().unwrap();
        let platform = test_platform(&temp, TestClipboardState::default());
        let ctx = egui::Context::default();
        let mut log = DiagnosticLog::new();

        pane.feed_remote_output(b"\x1b]52;c;cmVtb3RlIHR1aSBjb3B5\x07");
        pane.apply_resnapshot(b"ready");
        pane.apply_clipboard_store(&platform, &ctx, &mut log);
        assert_eq!(
            platform.clipboard.lock().unwrap().text.as_deref(),
            Ok("remote tui copy")
        );

        // A store fed after the resnapshot is newer and wins.
        pane.feed_remote_output(b"\x1b]52;c;Zmlyc3Q=\x07");
        pane.apply_resnapshot(b"ready");
        pane.feed_remote_output(b"\x1b]52;c;c2Vjb25k\x07");
        pane.apply_clipboard_store(&platform, &ctx, &mut log);
        assert_eq!(
            platform.clipboard.lock().unwrap().text.as_deref(),
            Ok("second")
        );
        pane.apply_clipboard_store(&platform, &ctx, &mut log);
        assert_eq!(
            platform.clipboard.lock().unwrap().text.as_deref(),
            Ok("second"),
            "a carried store must not be applied after a newer one"
        );
    }

    #[test]
    fn osc52_clipboard_failure_falls_back_to_egui_and_logs_only_the_length() {
        for fault in [ClipboardFault::Unavailable, ClipboardFault::WriteFails] {
            let mut pane = remote_test_pane();
            let temp = tempfile::tempdir().unwrap();
            let mut platform = test_platform(&temp, TestClipboardState::default());
            platform.clipboard_fault = fault;
            let ctx = egui::Context::default();
            let mut log = DiagnosticLog::new();

            pane.feed_remote_output(b"\x1b]52;c;cmVtb3RlIHR1aSBjb3B5\x07");
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                pane.apply_clipboard_store(&platform, ui.ctx(), &mut log);
            });
            output.textures_delta.clear();
            assert!(
                output
                    .platform_output
                    .commands
                    .contains(&egui::OutputCommand::CopyText("remote tui copy".to_owned())),
                "the egui clipboard must receive the text"
            );
            assert_eq!(
                platform.clipboard.lock().unwrap().text.as_deref(),
                Ok(""),
                "the failing native clipboard is unchanged"
            );
            let messages: Vec<&str> = log.entries().map(|entry| entry.message.as_str()).collect();
            assert!(
                messages.iter().any(|message| message.contains("15 bytes")),
                "{messages:?}"
            );
            assert!(
                messages
                    .iter()
                    .all(|message| !message.contains("remote tui copy")),
                "{messages:?}"
            );
        }
    }

    #[test]
    fn remote_image_paste_hint_names_the_uploaded_path() {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let mut pane = TerminalPane::open_remote(
            crate::tui::TerminalTarget::RemoteShell {
                authority: made_remote::protocol::AuthorityId([7; 16]),
            },
            24,
            80,
        );
        pane.attach_remote_transport(Box::new(SharedTransport {
            writes: writes.clone(),
            resized: Arc::new(Mutex::new(None)),
        }));
        pane.apply_resnapshot(b"ready");
        pane.resume_input();
        let mut log = DiagnosticLog::new();

        assert!(pane.finish_remote_image_paste("/tmp/made-upload.png", &mut log));
        assert_eq!(
            pane.input_notice.take().as_deref(),
            Some("Image uploaded to the server; its file path was pasted.")
        );
        assert!(pane.finish_remote_image_paste("/tmp/made-upload.png", &mut log));
        assert!(pane.input_notice.is_none(), "the hint is shown once");
    }

    struct QueuedTransport(std::collections::VecDeque<made_terminal::PtyEvent>);

    impl made_terminal::TerminalTransport for QueuedTransport {
        fn poll(&mut self) -> Option<made_terminal::PtyEvent> {
            self.0.pop_front()
        }
        fn write(&mut self, _bytes: &[u8]) -> Result<(), PtyError> {
            Ok(())
        }
        fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), PtyError> {
            Ok(())
        }
        fn status(&self) -> made_terminal::TransportStatus {
            made_terminal::TransportStatus::Connected
        }
        fn detach(&mut self) -> Result<(), PtyError> {
            Ok(())
        }
    }

    #[test]
    fn pumping_a_paused_remote_pane_leaves_resnapshot_frames_to_the_gate() {
        let mut pane = TerminalPane::open_remote(
            crate::tui::TerminalTarget::RemoteShell {
                authority: made_remote::protocol::AuthorityId([5; 16]),
            },
            24,
            80,
        );
        pane.attach_remote_transport(Box::new(QueuedTransport(
            [made_terminal::PtyEvent::Data(b"snapshot".to_vec())].into(),
        )));
        let mut log = DiagnosticLog::new();
        assert!(!pane.pump(&mut log));
        // `resize` pumps first; it must not consume them either.
        pane.resize(30, 100, &mut log);
        assert_eq!(pane.output_bytes(), 0, "paused pane consumed snapshot data");
        pane.resume_input();
        assert!(pane.pump(&mut log));
        assert_eq!(pane.output_bytes(), b"snapshot".len() as u64);
    }

    fn exited_remote_pane(
        target: crate::tui::TerminalTarget,
        events: Vec<made_terminal::PtyEvent>,
    ) -> TerminalPane {
        let mut pane = TerminalPane::open_remote(target, 24, 80);
        pane.attach_remote_transport(Box::new(QueuedTransport(events.into())));
        pane.resume_input();
        let mut log = DiagnosticLog::new();
        pane.pump(&mut log);
        pane
    }

    fn remote_grok() -> crate::tui::TerminalTarget {
        crate::tui::TerminalTarget::RemoteGrok {
            authority: made_remote::protocol::AuthorityId([9; 16]),
        }
    }

    /// A remote child's clean exit is the host's to answer; the banner shows
    /// only once the host decides it is not answered.
    #[test]
    fn a_remote_clean_exit_shows_no_banner_until_the_host_forces_it() {
        let mut pane = exited_remote_pane(
            remote_grok(),
            vec![
                made_terminal::PtyEvent::Data(b"last line".to_vec()),
                made_terminal::PtyEvent::Exited(made_platform::ExitStatus {
                    code: 0,
                    signal: None,
                }),
            ],
        );
        assert!(pane.exited_cleanly());
        assert_eq!(pane.exit_banner_message(), None);
        pane.force_exit_banner();
        assert_eq!(
            pane.exit_banner_message().as_deref(),
            Some("Grok SSH exited (exit code 0).")
        );
    }

    /// Unclean ends keep the banner at once: a failure beside the exit, an
    /// output that closed without a status, a non-zero code and a signal.
    #[test]
    fn a_remote_pane_keeps_its_banner_for_every_unclean_end() {
        use made_terminal::PtyEvent::{Eof, Exited, MonitorError, ReadError};
        let status = |code, signal: Option<&str>| {
            Exited(made_platform::ExitStatus {
                code,
                signal: signal.map(str::to_owned),
            })
        };
        for (events, expected) in [
            (vec![MonitorError("m".into())], "monitor failed: m"),
            (vec![ReadError("r".into())], "output failed: r"),
            (vec![Eof], "output closed."),
            (vec![status(3, None)], "exited (exit code 3)."),
            (vec![status(1, Some("Killed"))], "exited (signal Killed)."),
        ] {
            let pane = exited_remote_pane(remote_grok(), events);
            let banner = pane.exit_banner_message();
            assert!(
                banner
                    .as_deref()
                    .is_some_and(|text| text.contains(expected)),
                "{expected}: {banner:?}"
            );
            assert!(!pane.exited_cleanly(), "{expected}");
        }
    }

    /// The companion started the shell in this pane: the exit is forgotten,
    /// the screen stays and the pane names its new program.
    #[test]
    fn restarting_a_remote_pane_in_place_keeps_the_screen_and_forgets_the_exit() {
        let authority = made_remote::protocol::AuthorityId([9; 16]);
        let mut pane = exited_remote_pane(
            remote_grok(),
            vec![
                made_terminal::PtyEvent::Data(b"last line\r\n\x1b[?1049h\x1b[?1000h".to_vec()),
                made_terminal::PtyEvent::Exited(made_platform::ExitStatus {
                    code: 0,
                    signal: None,
                }),
            ],
        );
        assert!(pane.alternate_screen());
        pane.force_exit_banner();
        pane.restart_remote_in_place(crate::tui::TerminalTarget::RemoteShell { authority });
        assert!(pane.exit_status().is_none());
        assert_eq!(pane.exit_banner_message(), None);
        assert!(pane.is_running() && !pane.input_paused());
        assert_eq!(pane.target.program_label(), "Terminal SSH");
        // The companion relays the mode reset behind the old output.
        pane.feed_remote_output(LEAVE_PROGRAM_MODES);
        assert!(!pane.alternate_screen());
        assert!(
            pane.screen_text().contains("last line"),
            "{}",
            pane.screen_text()
        );
        // A later clean exit of the new child is the new program's own.
        assert_eq!(pane.exit_banner_message(), None);
    }

    /// A remote transport that reports `status` and queues `events`.
    struct StatusTransport(
        std::collections::VecDeque<made_terminal::PtyEvent>,
        made_terminal::TransportStatus,
    );

    impl made_terminal::TerminalTransport for StatusTransport {
        fn poll(&mut self) -> Option<made_terminal::PtyEvent> {
            self.0.pop_front()
        }
        fn write(&mut self, _bytes: &[u8]) -> Result<(), PtyError> {
            Ok(())
        }
        fn resize(&mut self, _rows: u16, _cols: u16) -> Result<(), PtyError> {
            Ok(())
        }
        fn status(&self) -> made_terminal::TransportStatus {
            self.1.clone()
        }
        fn detach(&mut self) -> Result<(), PtyError> {
            Ok(())
        }
    }

    /// What a remote Grok pane paints once its child exited with `code` while
    /// its transport reports `status`.
    #[cfg(unix)]
    fn remote_banner_text(status: made_terminal::TransportStatus, code: u32) -> String {
        let mut pane = TerminalPane::open_remote(remote_grok(), 24, 80);
        pane.attach_remote_transport(Box::new(StatusTransport(
            [made_terminal::PtyEvent::Exited(made_platform::ExitStatus {
                code,
                signal: None,
            })]
            .into(),
            status,
        )));
        pane.resume_input();
        let mut log = DiagnosticLog::new();
        pane.pump(&mut log);
        pane.force_exit_banner();
        let platform = made_platform::host_platform();
        let ctx = egui::Context::default();
        let mut metrics = Metrics::new();
        let (_, frame) = run_terminal_frame_capture(
            &ctx,
            &mut pane,
            &platform,
            &mut metrics,
            &mut log,
            Vec::new(),
        );
        frame_text(&frame)
    }

    /// While the SSH transport is connected the banner's action starts a
    /// shell and names no program; once it is lost the banner keeps
    /// Reconnect and offers no `Open shell`.
    #[cfg(unix)]
    #[test]
    fn the_banner_action_follows_the_transport_and_names_no_program() {
        use made_terminal::TransportStatus;
        for code in [3, 0] {
            let text = remote_banner_text(TransportStatus::Connected, code);
            assert!(text.contains("Open shell"), "{text}");
            assert!(text.contains("Grok SSH exited"), "{text}");
            assert!(!text.contains("Reconnect"), "{text}");
        }
        for status in [TransportStatus::Disconnected, TransportStatus::Failed] {
            let text = remote_banner_text(status, 3);
            assert!(text.contains("Reconnect Grok SSH"), "{text}");
            assert!(!text.contains("Open shell"), "{text}");
        }
    }

    /// The `Open shell` label, tooltip and accessible name (the label) name
    /// no program.
    #[test]
    fn the_open_shell_label_tooltip_and_accessible_name_name_no_program() {
        for text in [OPEN_SHELL_LABEL, OPEN_SHELL_TOOLTIP] {
            let lower = text.to_ascii_lowercase();
            for word in ["opencode", "grok", "claude", "terminal", "ssh"] {
                assert!(!lower.contains(word), "{text:?} names {word:?}");
            }
        }
        // A pane connected over SSH offers exactly that label.
        let mut pane = TerminalPane::open_remote(remote_grok(), 24, 80);
        pane.attach_remote_transport(Box::new(StatusTransport(
            Default::default(),
            made_terminal::TransportStatus::Connected,
        )));
        assert_eq!(pane.banner_action_label(), OPEN_SHELL_LABEL);
    }

    #[test]
    fn resnapshot_input_stays_paused_until_the_done_frame() {
        use crate::remote_session::{SnapshotGate, SnapshotStep};
        let mut pane = TerminalPane::open_remote(
            crate::tui::TerminalTarget::RemoteShell {
                authority: made_remote::protocol::AuthorityId([3; 16]),
            },
            24,
            80,
        );
        let mut gate = SnapshotGate::default();
        let (next, step) = gate.observe_empty();
        gate = next;
        assert_eq!(step, SnapshotStep::StillWaiting);
        assert!(pane.input_paused(), "an empty poll must not resume input");

        let (next, step) = gate.observe_frame(false);
        gate = next;
        assert_eq!(step, SnapshotStep::Feed { reset: true });
        pane.apply_resnapshot(b"partial-screen");
        assert!(pane.input_paused());

        let (next, step) = gate.observe_empty();
        gate = next;
        assert_eq!(step, SnapshotStep::StillWaiting);
        assert!(pane.input_paused(), "a later empty poll is still not done");

        let (next, step) = gate.observe_frame(false);
        gate = next;
        assert_eq!(step, SnapshotStep::Feed { reset: false });
        pane.feed_remote_output(b"-more");
        assert!(pane.input_paused());

        let (next, step) = gate.observe_frame(true);
        gate = next;
        assert_eq!(step, SnapshotStep::Complete { reset: false });
        pane.feed_remote_output(b"-end");
        pane.resume_input();
        assert!(!pane.input_paused());

        let (gate, step) = gate.observe_frame(true);
        assert_eq!(step, SnapshotStep::Live);
        assert!(gate.is_complete());
        assert!(
            !pane.input_paused(),
            "a second done must not pause or restart"
        );
    }
}
