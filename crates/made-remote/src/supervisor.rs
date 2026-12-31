//! Native per-tab owner. The supervisor process, not the SSH frontend, holds the
//! PTY. Frontend death drops the attachment only.
//!
//! No tmux binary, socket, config, probe, or fallback.
//!
//! # Platform contracts observed in this tree
//!
//! - Detach is `made_platform::spawn_detached_command` (module `detach` is
//!   private; that function is the re-export). It starts a new session, ignores
//!   SIGHUP, closes inherited stdio, and uses a private directory. The frontend
//!   calls it and passes `<data>/remote/detach` as that directory. This module
//!   does not reimplement OS detach.
//! - Endpoint publish uses the existing `write_private_metadata_atomic` /
//!   `read_private_metadata`. The draft helpers `write_private` and
//!   `read_private_file` are not the atomic API.
//! - `PtyProcess` is the owner. It is the public adapter over
//!   `Platform::spawn_pty` / `PtySession`. Dropping it is the scoped close;
//!   dropping an attachment does not drop it.
//! - `CwdReportSink` exists on `made_platform::shell_integration` but that
//!   module is still private. The import is the expected public path once
//!   platform registers it (task 3.1). No `cfg(target_os)` is added here.
use crate::{
    antigravity::AntigravityTracker,
    browser_host::BrowserHost,
    chat_agents::ChatAgent,
    chat_host::{ChatHost, Start, TerminalStart},
    chat_link::{self, ChildChange},
    claude::{self, ClaudeSpool, ClaudeTracker, ListingWorker},
    clipboard::Uploads,
    codex,
    discard_server::{Begin, Discards, WorkPoint, WorkProbe, WriteGate},
    filesystem::{Filesystem, PendingSave, Saves, WatchOutcome},
    git::GitRunner,
    git_branch::{BranchOutcome, BranchWrite, WriteControl},
    grok::{self, GrokTracker},
    integration::Integration,
    kept::{KeptSession, Record, Standing},
    protocol::*,
    sessions::SessionProgram,
    sync_server::Syncs,
};
use made_bridge::remote_rpc::{RpcConnection, RpcListener};
use made_chat::ValueId;
use made_platform::open_url::{RateDecision, UrlRateGate, UrlRequestSink, UrlToken};
use made_platform::shell_integration::{CwdReportSink, ShellLaunchPlan};
use made_platform::PtySize;
use made_terminal::{
    CellAttributes, CellSnapshot, CursorShape, InputModes, LineSnapshot, MouseMode, PtyEvent,
    PtyOptions, PtyProcess, ResumeToken, TerminalColor, TerminalCore, TerminalSize,
    TerminalSnapshot, Wake, RESUME_TOKEN_ENV,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

/// Scrollback bound shared with the local terminal. Not a replay log.
pub const SCROLLBACK_LINES: usize = 10_000;

/// Leaves the alternate screen and resets the input and display modes a
/// full-screen program may leave set when it exits: the scroll region and
/// origin mode (with the cursor kept where it is), autowrap, attributes,
/// cursor visibility and shape, cursor and keypad application modes, mouse
/// and focus reporting (including the UTF-8 and urxvt mouse encodings), the
/// enhanced keyboard protocol, bracketed paste and the window title. The terminal
/// pane uses the same bytes when it starts a shell after a local TUI exit.
pub const LEAVE_PROGRAM_MODES: &[u8] = b"\x1b[?1049l\x1b7\x1b[?6l\x1b[r\x1b8\x1b[?7h\x1b[0m\x1b[?25h\x1b[0 q\x1b[?1l\x1b>\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1004l\x1b[?2004l\x1b[<99u\x1b]2;\x07";

/// Starts the OpenCode integration a plain shell launch owns.
pub type IntegrationStart = Box<dyn FnOnce() -> Option<Integration> + Send>;

/// The shell a `StartShell` request runs: what `LaunchTarget::Shell` runs,
/// with the environment a fresh `Terminal SSH` shell gets.
pub struct FollowUpShell {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Set on top of the launch's environment: what a shell launch receives
    /// beyond this launch (`launch::LaunchEnvironment::follow_up`).
    pub env: Vec<(OsString, OsString)>,
    /// Starts the OpenCode integration a shell launch owns, for a launch that
    /// has none (Grok Build and Claude Code own no bridge until a shell takes
    /// their place). Its variable goes to the shell.
    pub integration: Option<IntegrationStart>,
}

/// Longest wait for output a finished child printed before its exit was
/// reported, when its terminal gives way to the follow-up shell.
const EXIT_OUTPUT_DRAIN: Duration = Duration::from_millis(100);

/// About one forwarded URL request per tab in this window; repeats of the
/// last URL inside it are coalesced.
pub const URL_REQUEST_WINDOW: Duration = Duration::from_secs(1);

/// Whether a routed URL request is acknowledged: a repeat inside the window
/// is coalesced, a different URL inside it is refused, and a fresh one is
/// acknowledged only when `deliver` queued its frame. It is recorded only
/// then, so an undelivered request's retry is fresh again rather than a
/// duplicate acknowledged without delivery.
fn url_request_acked(
    gate: &mut UrlRateGate,
    url: &made_platform::open_url::SafeUrl,
    now: Instant,
    deliver: impl FnOnce() -> bool,
) -> bool {
    match gate.check(url, now) {
        RateDecision::Duplicate => true,
        RateDecision::Limited => false,
        RateDecision::Fresh => {
            let delivered = deliver();
            if delivered {
                gate.record(url, now);
            }
            delivered
        }
    }
}

/// Point the child's `BROWSER` at the companion's URL helper mode: a
/// `made-open` symlink to the companion in this tab's private runtime
/// directory, since `BROWSER` cannot carry a mode argument. A user `BROWSER`
/// is preserved as `MADE_ORIGINAL_BROWSER`. On any failure the child keeps
/// its environment and no URL variables are set.
fn url_open_launch(
    runtime: &Path,
    companion: &Path,
    env: &mut Vec<(OsString, OsString)>,
) -> Option<(UrlRequestSink, UrlToken)> {
    use made_platform::open_url::{
        browser_environment, link_remote_helper, BROWSER_ENV, REMOTE_HELPER_NAME, URL_SOCKET_ENV,
        URL_TOKEN_ENV,
    };
    env.retain(|(key, _)| key != URL_SOCKET_ENV && key != URL_TOKEN_ENV);
    let helper = runtime.join(REMOTE_HELPER_NAME);
    link_remote_helper(companion, &helper).ok()?;
    let sink = UrlRequestSink::new(runtime).ok()?;
    let token = UrlToken::generate().ok()?;
    let inherited = env
        .iter()
        .find(|(key, _)| key == BROWSER_ENV)
        .map(|(_, value)| value.clone());
    let set = browser_environment(&helper, sink.socket_path(), &token, inherited.as_deref());
    env.retain(|(key, _)| set.iter().all(|(set_key, _)| set_key != key));
    env.extend(set);
    Some((sink, token))
}

#[derive(Debug)]
pub struct Lease {
    renewed: Instant,
    term: Duration,
}
impl Lease {
    pub fn new(now: Instant) -> Self {
        Self {
            renewed: now,
            term: DETACHED_LEASE,
        }
    }
    pub fn renew(&mut self, now: Instant) {
        self.renewed = now;
    }
    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.renewed) >= self.term
    }
    /// When the lease ends unless it is renewed first.
    fn deadline(&self) -> Option<Instant> {
        self.renewed.checked_add(self.term)
    }
}

#[derive(Serialize, Deserialize)]
pub struct ChildLaunch {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

pub use made_platform::locale::{ensure_utf8_locale, installed_locales};

#[derive(Serialize, Deserialize)]
pub struct Endpoint {
    pub addr: SocketAddr,
}

pub fn capability_bytes(identity: &Identity) -> Result<[u8; 32], ErrorCode> {
    serde_json::from_value(serde_json::to_value(&identity.tab).map_err(|_| ErrorCode::Io)?)
        .map_err(|_| ErrorCode::Io)
}

pub fn runtime_directory(base: &Path, identity: &Identity) -> Result<PathBuf, ErrorCode> {
    let capability = capability_bytes(identity)?;
    // Public one-way locator; never put the bearer capability in argv. A
    // collision refuses Open (exclusive directory creation), never aliases tabs.
    let name = made_bridge::Token::from_bytes(capability)
        .fingerprint()
        .replace(':', "-");
    Ok(base.join("remote/runtime").join(name))
}

fn set_var(
    env: &mut Vec<(OsString, OsString)>,
    key: impl Into<OsString>,
    value: impl Into<OsString>,
) {
    let key = key.into();
    env.retain(|(existing, _)| *existing != key);
    env.push((key, value.into()));
}

fn io_error(_: impl std::fmt::Debug) -> ErrorCode {
    ErrorCode::Io
}

fn publish_private(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), ErrorCode> {
    made_platform::write_private_metadata_atomic(directory, name, bytes, bytes.len().max(1))
        .map_err(io_error)
}

/// Bounded VT plus the PTY child. The attachment does not own this value.
pub struct NativeSession {
    /// None while the tab's agent runs in the chat.
    process: Option<PtyProcess>,
    vt: VtState,
    /// Called after the child's output or exit is queued, for this child and
    /// every child that replaces it.
    wake: Option<Wake>,
}

impl NativeSession {
    pub fn spawn(
        platform: &dyn made_platform::Platform,
        options: PtyOptions,
    ) -> Result<Self, ErrorCode> {
        let rows = options.size.rows;
        let cols = options.size.cols;
        let process = PtyProcess::spawn(platform, options).map_err(io_error)?;
        Ok(Self {
            process: Some(process),
            ..Self::empty(rows, cols)
        })
    }

    /// A terminal without a program.
    pub fn empty(rows: u16, cols: u16) -> Self {
        Self {
            process: None,
            vt: VtState::new(rows, cols),
            wake: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.process.is_none()
    }

    /// Leave the terminal without its program, which the caller ends.
    fn take_program(&mut self) -> Option<PtyProcess> {
        self.process.take()
    }

    /// Call `wake` after each output chunk or exit of the child is queued for
    /// [`Self::poll`], and of every child that replaces it.
    pub fn set_wake(&mut self, wake: Wake) {
        if let Some(process) = &mut self.process {
            process.set_wake(Arc::clone(&wake));
        }
        self.wake = Some(wake);
    }

    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref()?.pid()
    }

    /// Whether the managed child is still running. Monitor failure reports
    /// not running: ingestion must not attribute rows to an unobservable
    /// process.
    pub fn is_running(&self) -> bool {
        let process = self.process.as_ref();
        process.is_some_and(|process| process.try_is_running().unwrap_or(false))
    }

    /// Whether the shell runs a command that has the terminal.
    pub fn runs_command(&self) -> bool {
        let process = self.process.as_ref();
        process.is_some_and(PtyProcess::runs_command)
    }

    /// Whether the child is known to have ended. A monitor failure leaves
    /// its state unknown, which is not an end: replacing it could kill a
    /// child that still runs.
    pub fn has_ended(&self) -> bool {
        self.process
            .as_ref()
            .is_none_or(|process| process.try_is_running().is_ok_and(|running| !running))
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> Result<(), ErrorCode> {
        self.resize_pty_only(rows, cols)?;
        self.vt.resize(rows, cols);
        Ok(())
    }

    /// Change only the PTY window size, so the child gets SIGWINCH, and leave
    /// the bounded VT state alone. The redraw nudge uses it: the child repaints
    /// at the transient size and again at the real size, and the VT follows
    /// from that output.
    pub fn resize_pty_only(&mut self, rows: u16, cols: u16) -> Result<(), ErrorCode> {
        self.process.as_mut().map_or(Ok(()), |process| {
            process.resize(rows, cols).map_err(io_error)
        })
    }

    pub fn alternate_screen(&self) -> bool {
        self.vt.alternate_screen()
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<(), ErrorCode> {
        self.process.as_mut().map_or(Ok(()), |process| {
            process.write(bytes).map_err(|_| ErrorCode::Limit)
        })
    }

    pub fn terminate(&mut self) -> bool {
        self.process
            .as_mut()
            .is_none_or(|process| process.terminate().is_ok())
    }

    /// Replace the exited child by a new one in the same terminal, keeping
    /// the bounded VT state: the screen and scrollback the old child left
    /// stay, and the modes it may have left set are reset. Returns the old
    /// child's output that was still queued, then the mode reset, in the order
    /// the host has to apply them; the VT already holds all of it. A child
    /// that cannot start leaves the session untouched.
    pub fn restart(
        &mut self,
        platform: &dyn made_platform::Platform,
        options: PtyOptions,
    ) -> Result<Vec<Vec<u8>>, ErrorCode> {
        if !self.has_ended() {
            return Err(ErrorCode::InvalidRequest);
        }
        let mut next = PtyProcess::spawn(platform, options).map_err(io_error)?;
        if let Some(wake) = &self.wake {
            next.set_wake(Arc::clone(wake));
        }
        let Some(mut old) = self.process.replace(next) else {
            return Ok(Vec::new());
        };
        // The exit can be reported before the reader forwarded the child's
        // last bytes; a process it left behind may keep writing, so the
        // deadline ends the drain.
        let mut pieces = Vec::new();
        let end = Instant::now() + EXIT_OUTPUT_DRAIN;
        loop {
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok(PtyEvent::Data(data)) = old.recv_timeout(remaining) else {
                break;
            };
            self.vt.feed(&data);
            pieces.push(data);
        }
        let _ = old.terminate();
        self.vt.feed(LEAVE_PROGRAM_MODES);
        pieces.push(LEAVE_PROGRAM_MODES.to_vec());
        Ok(pieces)
    }

    /// Feed already-read PTY bytes into the bounded core. Raw bytes are not kept.
    pub fn observe(&mut self, bytes: &[u8]) {
        self.vt.feed(bytes);
    }

    pub fn poll(&mut self) -> Option<PtyEvent> {
        self.process.as_mut()?.poll()
    }

    pub fn resnapshot(&self) -> Vec<u8> {
        self.vt.resnapshot()
    }
}

/// Primary grid retained across alternate-screen entry. Alacritty does not
/// expose the inactive grid, so it is captured right before the sequence that
/// leaves it. While the primary screen is active the core holds it itself and
/// nothing is kept.
pub struct VtState {
    core: TerminalCore,
    primary: Option<PrimaryRetention>,
    enter: AlternateScreenEntry,
}

struct PrimaryRetention {
    history: Vec<LineSnapshot>,
    screen: TerminalSnapshot,
    modes: InputModes,
}

impl VtState {
    pub fn new(rows: u16, cols: u16) -> Self {
        let mut core = TerminalCore::with_size(size_of(rows, cols), SCROLLBACK_LINES);
        core.resize(usize::from(rows.max(1)), usize::from(cols.max(1)));
        Self {
            core,
            primary: None,
            enter: AlternateScreenEntry::default(),
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.core
            .resize(usize::from(rows.max(1)), usize::from(cols.max(1)));
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let mut fed = 0;
        for (index, byte) in bytes.iter().enumerate() {
            if !self.enter.completes_on(*byte) {
                continue;
            }
            // The final byte has not reached the core yet, so the primary
            // screen is still exactly what the program is about to leave.
            if index > fed {
                self.core.feed(&bytes[fed..index]);
                fed = index;
            }
            if !self.core.alternate_screen() {
                self.primary = Some(PrimaryRetention::capture(&self.core));
            }
        }
        if fed < bytes.len() {
            self.core.feed(&bytes[fed..]);
        }
        if !self.core.alternate_screen() {
            self.primary = None;
        }
        // OSC 52 copies are applied by the client's own core; do not retain them.
        let _ = self.core.take_clipboard_store();
    }

    pub fn resnapshot(&self) -> Vec<u8> {
        match &self.primary {
            Some(primary) => encode_resnapshot(&self.core, primary),
            None => encode_resnapshot(&self.core, &PrimaryRetention::capture(&self.core)),
        }
    }

    pub fn alternate_screen(&self) -> bool {
        self.core.alternate_screen()
    }

    pub fn modes(&self) -> InputModes {
        self.core.input_modes()
    }

    pub fn screen_text(&self) -> String {
        self.core.screen_text()
    }
}

impl PrimaryRetention {
    fn capture(core: &TerminalCore) -> Self {
        Self {
            history: core.history(SCROLLBACK_LINES),
            screen: core.snapshot(),
            modes: core.input_modes(),
        }
    }
}

fn size_of(rows: u16, cols: u16) -> TerminalSize {
    TerminalSize {
        rows: usize::from(rows.max(1)),
        cols: usize::from(cols.max(1)),
    }
}

/// Finds the final byte of a `CSI ? Pm h` that selects the alternate screen
/// (1049, alone or in a list: the only mode the terminal core enters it on),
/// one byte at a time so a sequence split across reads is still found. It follows the parser's own transitions:
/// ESC restarts a sequence, CAN and SUB abort it, other C0 controls run
/// without ending it.
#[derive(Default)]
struct AlternateScreenEntry {
    state: EntryState,
    param: u16,
    alternate: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum EntryState {
    #[default]
    Ground,
    Escape,
    CsiStart,
    CsiPrivate,
    CsiIgnore,
}

impl AlternateScreenEntry {
    /// Whether `byte` ends a sequence that enters the alternate screen.
    fn completes_on(&mut self, byte: u8) -> bool {
        match byte {
            0x1b => {
                self.state = EntryState::Escape;
                return false;
            }
            0x18 | 0x1a => {
                self.state = EntryState::Ground;
                return false;
            }
            0x00..=0x1f | 0x7f => return false,
            _ => {}
        }
        match (self.state, byte) {
            (EntryState::Ground, _) => {}
            (EntryState::Escape, b'[') => self.state = EntryState::CsiStart,
            (EntryState::Escape, _) => self.state = EntryState::Ground,
            (EntryState::CsiStart, b'?') => {
                self.state = EntryState::CsiPrivate;
                self.param = 0;
                self.alternate = false;
            }
            (EntryState::CsiPrivate, b'0'..=b'9') => {
                self.param = self
                    .param
                    .saturating_mul(10)
                    .saturating_add(u16::from(byte - b'0'));
            }
            (EntryState::CsiPrivate, b';' | b':') => self.end_param(),
            (
                EntryState::CsiStart | EntryState::CsiPrivate | EntryState::CsiIgnore,
                0x40..=0x7e,
            ) => {
                self.end_param();
                let entered =
                    self.state == EntryState::CsiPrivate && self.alternate && byte == b'h';
                self.state = EntryState::Ground;
                return entered;
            }
            (EntryState::CsiStart | EntryState::CsiPrivate, _) => {
                self.state = EntryState::CsiIgnore
            }
            (EntryState::CsiIgnore, _) => {}
        }
        false
    }

    fn end_param(&mut self) {
        self.alternate |= self.param == 1049;
        self.param = 0;
    }
}

fn encode_resnapshot(core: &TerminalCore, primary: &PrimaryRetention) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x1b[0m");
    paint_history(&mut out, &primary.history, primary.screen.size.rows);
    // No `ESC[2J`: `paint_viewport` writes every cell of every row, and the
    // client feeds this into a fresh grid. An erase-display would also push a
    // blank line into the client's scrollback, which surfaces as an empty
    // first row above the prompt once the pane grows past the attach size.
    paint_viewport(&mut out, &primary.screen);
    push_modes(&mut out, &primary.modes);
    push_cursor(&mut out, &primary.screen);
    if core.alternate_screen() {
        out.extend_from_slice(b"\x1b[?1049h");
        let alternate = core.snapshot();
        paint_viewport(&mut out, &alternate);
        push_modes(&mut out, &core.input_modes());
        push_cursor(&mut out, &alternate);
    }
    out
}

fn paint_history(out: &mut Vec<u8>, history: &[LineSnapshot], rows: usize) {
    if history.is_empty() || rows == 0 {
        return;
    }
    // Write the history from the top row, then scroll the viewport blank:
    // every history line ends up in the client's scrollback and no blank
    // line precedes it. The viewport is painted over the empty grid next.
    push_cup(out, 0, 0);
    for line in history {
        push_line_text(out, line);
        if !line.wrapped {
            out.extend_from_slice(b"\r\n");
        }
    }
    for _ in 1..rows {
        out.extend_from_slice(b"\r\n");
    }
}

fn paint_viewport(out: &mut Vec<u8>, snapshot: &TerminalSnapshot) {
    let cols = snapshot.size.cols;
    for row in 0..snapshot.size.rows {
        push_cup(out, row, 0);
        let start = row * cols;
        push_cells(out, &snapshot.cells[start..start + cols]);
    }
}

fn push_line_text(out: &mut Vec<u8>, line: &LineSnapshot) {
    push_cells(out, &line.cells);
}

type Style = (TerminalColor, TerminalColor, CellAttributes);

/// Cell text with its colors and attributes. Without them a reattached TUI
/// shows monochrome text that the application, believing the old screen is
/// intact, only partly repaints. Each call starts and ends in the default style.
fn push_cells(out: &mut Vec<u8>, cells: &[CellSnapshot]) {
    let default = Style::default();
    let mut style = default;
    for cell in cells {
        if cell.wide_spacer {
            continue;
        }
        let wanted = (cell.fg, cell.bg, cell.attributes);
        if wanted != style {
            push_sgr(out, wanted);
            style = wanted;
        }
        push_char(out, cell.ch);
        for extra in &cell.combining {
            push_char(out, *extra);
        }
    }
    if style != default {
        out.extend_from_slice(b"\x1b[0m");
    }
}

fn push_sgr(out: &mut Vec<u8>, (fg, bg, attributes): Style) {
    out.extend_from_slice(b"\x1b[0");
    for (on, code) in [
        (attributes.bold, 1),
        (attributes.dim, 2),
        (attributes.italic, 3),
        (attributes.underline, 4),
        (attributes.inverse, 7),
        (attributes.hidden, 8),
        (attributes.strikethrough, 9),
    ] {
        if on {
            let _ = write!(out, ";{code}");
        }
    }
    for (color, base) in [(fg, 30), (bg, 40)] {
        match color {
            TerminalColor::Default => {}
            TerminalColor::Indexed(index) => {
                let _ = write!(out, ";{};5;{index}", base + 8);
            }
            TerminalColor::Rgb(r, g, b) => {
                let _ = write!(out, ";{};2;{r};{g};{b}", base + 8);
            }
        }
    }
    out.push(b'm');
}

fn push_char(out: &mut Vec<u8>, ch: char) {
    let ch = if ch.is_control() { ' ' } else { ch };
    let mut buf = [0u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
}

fn push_cup(out: &mut Vec<u8>, row: usize, col: usize) {
    let _ = write!(out, "\x1b[{};{}H", row + 1, col + 1);
}

fn push_modes(out: &mut Vec<u8>, modes: &InputModes) {
    private_mode(out, 1, modes.app_cursor);
    if modes.app_keypad {
        out.extend_from_slice(b"\x1b=");
    } else {
        out.extend_from_slice(b"\x1b>");
    }
    private_mode(out, 1000, false);
    private_mode(out, 1002, false);
    private_mode(out, 1003, false);
    let mouse = match modes.mouse_mode {
        MouseMode::Click => Some(1000),
        MouseMode::Drag => Some(1002),
        MouseMode::Motion => Some(1003),
        MouseMode::Off => None,
    };
    if let Some(mode) = mouse {
        private_mode(out, mode, true);
    }
    private_mode(out, 1006, modes.sgr_mouse);
    private_mode(out, 1004, modes.focus_reporting);
    private_mode(out, 2004, modes.bracketed_paste);
    if modes.csi_u {
        out.extend_from_slice(b"\x1b[=1u");
    } else {
        out.extend_from_slice(b"\x1b[=0u");
    }
}

fn private_mode(out: &mut Vec<u8>, mode: u16, on: bool) {
    let flag = if on { 'h' } else { 'l' };
    let _ = write!(out, "\x1b[?{mode}{flag}");
}

fn push_cursor(out: &mut Vec<u8>, snapshot: &TerminalSnapshot) {
    let cursor = &snapshot.cursor;
    if cursor.shape == CursorShape::Hidden || !cursor.visible {
        out.extend_from_slice(b"\x1b[?25l");
    } else {
        out.extend_from_slice(b"\x1b[?25h");
        let style = match (cursor.shape, cursor.blinking) {
            (CursorShape::Underline, true) => 3,
            (CursorShape::Underline, false) => 4,
            (CursorShape::Bar, true) => 5,
            (CursorShape::Bar, false) => 6,
            (_, true) => 1,
            (_, false) => 2,
        };
        let _ = write!(out, "\x1b[{style} q");
    }
    push_cup(out, cursor.row, cursor.col);
}

/// A latched wakeup: [`Bell::ring`] sets it and wakes the waiter, and
/// [`Bell::wait`] returns once it is set, clearing it. A ring that comes
/// before the wait is never lost, and several rings before one wait are one.
#[derive(Default)]
pub struct Bell {
    rung: Mutex<bool>,
    changed: Condvar,
}

impl Bell {
    pub fn ring(&self) {
        *self.rung.lock().unwrap_or_else(|error| error.into_inner()) = true;
        self.changed.notify_all();
    }

    /// Wait until the bell rings or `deadline` passes (never, for `None`).
    pub fn wait(&self, deadline: Option<Instant>) {
        let mut rung = self.rung.lock().unwrap_or_else(|error| error.into_inner());
        while !*rung {
            match deadline {
                None => {
                    rung = self
                        .changed
                        .wait(rung)
                        .unwrap_or_else(|error| error.into_inner());
                }
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return;
                    }
                    rung = self
                        .changed
                        .wait_timeout(rung, left)
                        .unwrap_or_else(|error| error.into_inner())
                        .0;
                }
            }
        }
        *rung = false;
    }

    /// A [`Wake`] that rings this bell.
    pub fn waker(self: &Arc<Self>) -> Wake {
        let bell = Arc::clone(self);
        Arc::new(move || bell.ring())
    }
}

/// Rings its bell when dropped. Declared after the senders of a channel, it
/// tells the thread waiting on the bell that the channel closed.
pub struct RingOnDrop(pub Arc<Bell>);

impl Drop for RingOnDrop {
    fn drop(&mut self) {
        self.0.ring();
    }
}

#[derive(Clone)]
struct OutputQueue {
    control: SyncSender<WireEnvelope>,
    data: SyncSender<WireEnvelope>,
    /// Streamed frames that are queued or being written.
    streamed: Arc<AtomicUsize>,
    /// Bytes of terminal output that are queued or being written.
    terminal: Arc<AtomicUsize>,
    /// The writer's bell, rung for every queued frame.
    queued: Arc<Bell>,
    /// Shared by every clone, after the senders: the last clone dropped tells
    /// the writer that both lanes closed.
    _closed: Arc<RingOnDrop>,
}

impl OutputQueue {
    // The unsent frame has to travel in `TrySendError` so the caller can keep it.
    #[allow(clippy::result_large_err)]
    fn try_send(&self, frame: WireEnvelope) -> Result<(), TrySendError<WireEnvelope>> {
        let sent = if is_streamed(&frame.operation) {
            // Counted first: the writer may be done with it at once.
            self.streamed.fetch_add(1, Ordering::Relaxed);
            let sent = self.data.try_send(frame);
            if sent.is_err() {
                self.streamed.fetch_sub(1, Ordering::Relaxed);
            }
            sent
        } else if let Operation::TerminalOutput { data, .. } = &frame.operation {
            let size = data.as_bytes().len();
            let queued = self.terminal.fetch_add(size, Ordering::Relaxed);
            let sent = if queued > 0 && queued + size > MAX_QUEUED_OUTPUT {
                Err(TrySendError::Full(frame))
            } else {
                self.data.try_send(frame)
            };
            if sent.is_err() {
                self.terminal.fetch_sub(size, Ordering::Relaxed);
            }
            sent
        } else if is_data(&frame.operation) {
            self.data.try_send(frame)
        } else {
            self.control.try_send(frame)
        };
        if sent.is_ok() {
            self.queued.ring();
        }
        sent
    }
}

/// The frame that answers `request` with `operation`, and whether it is that
/// frame. The writer drops a frame the wire refuses, which would leave the
/// request pending until its client times it out, so such a reply becomes an
/// `Error` for the request instead.
pub fn reply_frame(request: &WireEnvelope, operation: Operation) -> (WireEnvelope, bool) {
    let response = WireEnvelope::new(request.identity.clone(), request.request_id, operation);
    if encode(&response).is_ok() {
        return (response, true);
    }
    let error = Operation::Error {
        code: ErrorCode::Io,
    };
    (
        WireEnvelope::new(request.identity.clone(), request.request_id, error),
        false,
    )
}

/// Next resnapshot frame. `completed` stays false until the single `done: true`
/// frame is produced. Live output must not be emitted before that.
pub fn next_snapshot_frame(rest: &[u8], completed: bool) -> Option<(Operation, usize, bool)> {
    if completed {
        return None;
    }
    if rest.is_empty() {
        let data = Chunk::new(Vec::new()).ok()?;
        return Some((Operation::TerminalOutput { data, done: true }, 0, true));
    }
    let take = MAX_CHUNK_BYTES.min(rest.len());
    let data = Chunk::new(rest[..take].to_vec()).ok()?;
    Some((Operation::TerminalOutput { data, done: false }, take, false))
}

/// Live PTY bytes after the resnapshot. Never a second `done: true`, never empty.
pub fn live_terminal_output(bytes: &[u8]) -> Option<Operation> {
    if bytes.is_empty() {
        return None;
    }
    let data = Chunk::new(bytes.to_vec()).ok()?;
    Some(Operation::TerminalOutput { data, done: false })
}

/// Claude Code state rides the data lane too, so it reaches the client after
/// the resnapshot frames queued before it, never ahead of the completing one.
/// So does the child's exit: it follows every output frame the child printed
/// before it, and the state pushed before it.
fn is_data(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::TerminalOutput { .. }
            | Operation::TerminalExit { .. }
            | Operation::Listed { .. }
            | Operation::GitResult { .. }
            | Operation::PreviewResult { .. }
            | Operation::DocumentResult { .. }
            | Operation::MediaResult { .. }
            | Operation::DocumentImageResult { .. }
            | Operation::DiffResult { .. }
            | Operation::BranchListResult { .. }
            | Operation::HistoryResult { .. }
            | Operation::WorktreeCountsResult { .. }
            | Operation::DiscardPart { .. }
            | Operation::CodexSnapshot { .. }
            | Operation::CodexEvent { .. }
            | Operation::AntigravitySnapshot { .. }
            | Operation::AntigravityEvent { .. }
            | Operation::ClaudeSnapshot { .. }
            | Operation::ClaudeEvent { .. }
            | Operation::ClaudeListing { .. }
            | Operation::BrowserLink { .. }
            | Operation::ChatLink { .. }
    )
}

struct Attachment {
    stream: TcpStream,
    input: Receiver<WireEnvelope>,
    output: OutputQueue,
    identity: Identity,
    request: u64,
    watch_request: Option<u64>,
    snapshot_rest: Vec<u8>,
    /// Set only after the single completing `done: true` frame is queued.
    snapshot_closed: bool,
    /// Re-emit the shell cwd once the resnapshot has been queued.
    cwd_pending: bool,
    pending_relay: Option<Vec<u8>>,
    pending_control: Vec<WireEnvelope>,
    /// Frames of a multi-frame reply that did not fit the data lane yet, sent
    /// in order as it drains. Bounded by `MAX_PENDING_STREAM`.
    pending_stream: std::collections::VecDeque<WireEnvelope>,
    /// Those of images, sent only when no other reply is held back. They are of
    /// one read of each kind at a time.
    pending_images: std::collections::VecDeque<WireEnvelope>,
    /// A piece of the chat's or the browsers' channel that the data lane had no
    /// room for.
    pending_piece: Option<WireEnvelope>,
    /// The channel of the chat, the last one of this connection.
    chat: Option<chat_link::Carried<chat_link::ToHost, chat_link::ToPanel>>,
}

/// Most bytes of terminal output in the data lane at once. On a slow connection
/// everything behind them waits, also what follows a Ctrl-C.
pub const MAX_QUEUED_OUTPUT: usize = 128 * 1024;

/// Most chunks of output that wait between the PTY and that lane.
const PTY_QUEUE_CHUNKS: usize = MAX_QUEUED_OUTPUT / made_terminal::pty::READ_CHUNK_MAX;

/// Most frames of multi-frame replies in the data lane at once. Terminal output
/// and every other reply wait behind these only, however large the rest is.
const MAX_STREAMED: usize = 2;

/// Most frames of multi-frame replies one attachment holds back. A 16 MiB
/// media read is 257 frames, so one such reply always fits; a second large
/// reply is refused as a whole (`Limit`) until the first has drained.
const MAX_PENDING_STREAM: usize = 512;

/// Whether a reply operation is one of the large, chunked replies of the
/// editing, media, diff and branch surface.
fn is_streamed(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::DocumentResult { .. }
            | Operation::MediaResult { .. }
            | Operation::DocumentImageResult { .. }
            | Operation::DiffResult { .. }
            | Operation::BranchListResult { .. }
            | Operation::HistoryResult { .. }
            | Operation::BrowserLink { .. }
            | Operation::ChatLink { .. }
    )
}

/// Whether a reply operation carries the bytes of an image.
fn is_image(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::MediaResult { .. } | Operation::DocumentImageResult { .. }
    )
}

/// Requests whose answer waits on git or on a long walk of the tree. They run
/// one at a time on a worker thread, so a slow `git`, or a delete of a large
/// tree, never stops the loop that serves the terminal, heartbeats and every
/// other request. The worktree counts have a worker of their own: they may
/// take most of the time the client waits for any of the others.
fn is_heavy(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::DeleteCheck { .. }
            | Operation::DeletePermanent { .. }
            | Operation::DiffRead { .. }
            | Operation::BranchRead
            | Operation::HistoryRead { .. }
            | Operation::WorktreeCountsRead
    )
}

/// Most heavy requests held while one runs; the client sends one at a time.
const MAX_HEAVY_QUEUED: usize = 8;

type HeavyDone = (WireEnvelope, Result<Vec<Operation>, ErrorCode>);

struct HeavyWork {
    sender: mpsc::Sender<HeavyDone>,
    results: Receiver<HeavyDone>,
    /// The request on the worker, if any.
    running: Option<u64>,
    /// The running request was cancelled: its answer is dropped. The worker
    /// sees it too.
    running_cancelled: Arc<AtomicBool>,
    /// Each request with the view of the filesystem it was accepted under.
    queue: std::collections::VecDeque<(WireEnvelope, Filesystem)>,
}

impl Default for HeavyWork {
    fn default() -> Self {
        let (sender, results) = mpsc::channel();
        Self {
            sender,
            results,
            running: None,
            running_cancelled: Arc::default(),
            queue: std::collections::VecDeque::new(),
        }
    }
}

fn run_heavy(
    files: &Filesystem,
    git: &GitRunner,
    operation: &Operation,
    worktree_counts_budget: Duration,
    worktree_counts_payload_bytes: usize,
    wanted: &dyn Fn() -> bool,
) -> Result<Vec<Operation>, ErrorCode> {
    Ok(match operation {
        Operation::DeleteCheck { path } => vec![Operation::DeleteChecked {
            path: path.clone(),
            recoverable: files.recoverable(git, path),
        }],
        Operation::DeletePermanent { path, recheck } => vec![Operation::DeleteResult {
            outcome: files.delete_permanent(git, path, *recheck),
        }],
        Operation::DiffRead {
            side,
            path,
            original,
        } => return files.diff(git, *side, path, original.as_ref()),
        Operation::BranchRead => return files.branches(git),
        Operation::HistoryRead { query } => return files.history(git, query),
        Operation::WorktreeCountsRead => vec![read_worktree_counts(
            files.root(),
            git,
            worktree_counts_budget,
            worktree_counts_payload_bytes,
            wanted,
        )?],
        _ => return Err(ErrorCode::InvalidRequest),
    })
}

/// Read whole-working-tree change counts for non-bare worktrees listed by the
/// current root's repository using only hardened read-only git reads.
///
/// Strictly confined to resolved directories belonging to the current root's
/// repository (`common_dir` verified), capped at [`MAX_WORKTREE_COUNTS`],
/// guarded against [`MAX_FRAME_BYTES`], and bounded in total wall-clock time
/// by `budget` (default [`WORKTREE_COUNTS_BUDGET`]). Once `wanted` says no,
/// no further worktree is read.
fn read_worktree_counts(
    root: &Path,
    git: &GitRunner,
    budget: Duration,
    max_payload_bytes: usize,
    wanted: &dyn Fn() -> bool,
) -> Result<Operation, ErrorCode> {
    use crate::git::{
        parse_porcelain_v1_z, parse_worktree_entries, resolve_git_dirs, ChangeCounts, GitCommand,
        GitRunError,
    };

    let deadline = Instant::now() + budget;
    let root_dirs = resolve_git_dirs(root).ok_or(ErrorCode::Unavailable)?;
    let listed = git
        .read_bytes_by(GitCommand::WorktreeList, root, deadline)
        .map_err(|_| ErrorCode::Unavailable)?;
    let listed = std::str::from_utf8(&listed).map_err(|_| ErrorCode::Unavailable)?;

    let mut worktrees = parse_worktree_entries(listed);
    let mut truncated = worktrees.len() > MAX_WORKTREE_COUNTS;
    worktrees.truncate(MAX_WORKTREE_COUNTS);

    let mut frame_budget = WorktreeCountsFrameBudget::new(max_payload_bytes);
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();

    for worktree in worktrees {
        if !wanted() {
            return Err(ErrorCode::Stale);
        }
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        if worktree.missing || !worktree.path.is_absolute() {
            continue;
        }
        let Ok(canonical) = fs::canonicalize(&worktree.path) else {
            continue;
        };
        if !canonical.is_dir() || fs::symlink_metadata(canonical.join(".git")).is_err() {
            continue;
        }
        if resolve_git_dirs(&canonical).is_none_or(|dirs| dirs.common_dir != root_dirs.common_dir) {
            continue;
        }
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let Ok(remote_path) = crate::filesystem::remote(&worktree.path)
            .or_else(|_| crate::filesystem::remote(&canonical))
        else {
            continue;
        };

        // Check worst-case serialized entry size before spawning `git status`
        // so we neither waste work nor risk exceeding `MAX_FRAME_BYTES`.
        let worst_case = WorktreeCountEntry {
            path: remote_path.clone(),
            counts: Some(ChangeCounts {
                conflicted: usize::MAX,
                staged: usize::MAX,
                modified: usize::MAX,
                untracked: usize::MAX,
            }),
        };
        if !frame_budget.can_fit(&worst_case) {
            truncated = true;
            break;
        }

        let counts = match git.read_bytes_by(GitCommand::Status, &canonical, deadline) {
            Ok(bytes) => Some(ChangeCounts::from_records(&parse_porcelain_v1_z(&bytes))),
            Err(GitRunError::Deadline) => {
                truncated = true;
                break;
            }
            Err(_) => None,
        };
        let entry = WorktreeCountEntry {
            path: remote_path,
            counts,
        };
        if !frame_budget.try_push(&entry) {
            truncated = true;
            break;
        }
        entries.push(entry);
    }

    Ok(Operation::WorktreeCountsResult { entries, truncated })
}

/// Heartbeat, terminal I/O, and close are not filesystem-generation scoped.
pub fn generation_exempt(operation: &Operation) -> bool {
    matches!(
        operation,
        Operation::Heartbeat
            | Operation::Capabilities
            | Operation::Leave
            | Operation::Close
            | Operation::Cancel { .. }
            | Operation::TerminalInput { .. }
            | Operation::TerminalResize { .. }
            | Operation::StartShell { .. }
            | Operation::BrowserLink { .. }
            | Operation::ChatLink { .. }
            | Operation::SessionState
            | Operation::Focus { .. }
            | Operation::GrokState
            | Operation::AntigravityState
            | Operation::ClaudeState
            | Operation::ClaudeTrigger
            | Operation::UploadBegin { .. }
            | Operation::UploadChunk { .. }
            | Operation::UploadCommit { .. }
            | Operation::UploadAbort { .. }
            // The write belongs to the repository, not to a root generation: a
            // root change must not make a running write look unknown.
            | Operation::BranchWriteStatus { .. }
            | Operation::SyncStatus { .. }
            | Operation::DiscardStatus { .. }
            | Operation::DiscardRead { .. }
            | Operation::DiscardAbort { .. }
            | Operation::DiscardCancel { .. }
            | Operation::WriteQuery
    )
}

pub fn transport_matches(request: &Identity, current: &Identity) -> bool {
    request.tab.authenticates(&current.tab)
        && request.authority == current.authority
        && request.epoch == current.epoch
}

pub struct Supervisor {
    identity: Identity,
    runtime: PathBuf,
    session: NativeSession,
    filesystem: Filesystem,
    uploads: Uploads,
    saves: Saves,
    /// The hardened git runner of every read and write of this tab.
    git: GitRunner,
    /// The one write of this tab. Git runs on its own thread to completion
    /// whatever the connection does; the attached client asks for the outcome
    /// by id.
    writes: WriteGate,
    discards: Discards,
    /// The sync operations of this tab, under `writes`.
    syncs: Syncs,
    /// Set when the supervisor ends: git's process group is then stopped, the
    /// only way a started write ends early.
    write_abort: Arc<AtomicBool>,
    probe: WorkProbe,
    /// Set by a test: how the listener fails from then on.
    accept_fails: Option<AcceptFailure>,
    heavy: HeavyWork,
    /// The `WorktreeCountsRead` that runs and the one waiting for it.
    worktree_counts: HeavyWork,
    worktree_counts_budget: Duration,
    worktree_counts_payload_bytes: usize,
    integration: Option<Integration>,
    grok: GrokTracker,
    grok_detected: bool,
    claude: ClaudeTracker,
    /// The tab's spool, removed with the supervisor.
    _claude_spool: Option<ClaudeSpool>,
    /// A `ClaudeState` request answered once the resnapshot completes.
    claude_state_pending: Option<WireEnvelope>,
    /// The current attachment asked for Claude Code state. Pushes start only
    /// then, so a client that never asks never receives them.
    claude_subscribed: bool,
    antigravity: AntigravityTracker,
    antigravity_state_pending: Option<WireEnvelope>,
    antigravity_subscribed: bool,
    codex: Option<codex::Tracker>,
    codex_setup: Option<Receiver<CodexSetup>>,
    codex_snapshot: CodexSessionSnapshot,
    codex_state_pending: Option<WireEnvelope>,
    codex_subscribed: bool,
    codex_sent_revision: u64,
    /// The tab's browsers. Absent when they could not be offered.
    browser: Option<BrowserHost>,
    /// The chat with the tab's agent. A shell has none.
    chat: Option<Arc<ChatHost>>,
    /// Ends it, once the tab does.
    chat_end: Option<thread::JoinHandle<()>>,
    /// The agent of the tab, which the terminal's program is.
    target: LaunchTarget,
    /// Where the tab was opened.
    folder: RemotePath,
    /// What the end of the terminal's program told, while that is awaited.
    ending: Option<Receiver<Option<ValueId>>>,
    lease: Lease,
    keep: Keep,
    attachment: Option<Attachment>,
    attached_once: bool,
    cwd_sink: CwdReportSink,
    /// The tab's URL request endpoint and the token its child presents. Absent
    /// when the helper link or the endpoint could not be created; the child
    /// then keeps its own `BROWSER`.
    url_open: Option<(UrlRequestSink, UrlToken)>,
    url_gate: UrlRateGate,
    shell_plan: Option<ShellLaunchPlan>,
    shell_cwd: Option<RemotePath>,
    /// Where the program started when the launch folder was gone.
    stand_in: Option<RemotePath>,
    /// A validated report has arrived, so a reattach must restore it: the
    /// client forgets the shell root with each new epoch.
    cwd_reported: bool,
    /// Current PTY window size as last requested by an attach or resize.
    pty_size: (u16, u16),
    /// The child is the user's shell rather than a TUI launched by Made.
    shell_target: bool,
    /// The remote interactive shell a `StartShell` request starts after the
    /// launch child ended. Absent for a companion that was not given one.
    follow_up: Option<FollowUpShell>,
    /// The launch environment before any shell bootstrap, which the follow-up
    /// shell starts from, and the companion that reports its directory.
    launch_env: Vec<(OsString, OsString)>,
    companion: PathBuf,
    /// Output the replaced child printed last, then the mode reset, still to
    /// reach the attached client before the new shell's own output.
    relay_tail: VecDeque<Vec<u8>>,
    /// The current child's exit was queued for the attached client. A child
    /// exits once: reporting it every pass would flood the client and reach
    /// the shell that replaces the child.
    exit_reported: bool,
    redraw: Option<RedrawNudge>,
    closed: bool,
    git_reads: GitReads,
    /// Rung by every source the loop serves when it delivers something: the
    /// listener's accepts and authentications, the attachment's reader and
    /// writer, the PTY, the cwd report and URL request sinks, the watchers,
    /// the workers and the OpenCode bridge. The loop sleeps on it until then
    /// or its next deadline.
    bell: Arc<Bell>,
    /// Counts loop passes and attachment writer passes, for tests.
    counters: Option<(Arc<AtomicU64>, Arc<AtomicU64>)>,
}

/// What decides how long the session goes on without a Made, and what another
/// one is told of it.
struct Keep {
    /// The authority that the listener asks for.
    listener: AuthorityId,
    /// Made said that it leaves, and none came back.
    left: bool,
    /// When the attached Made was heard last.
    heard: Instant,
    /// Whether the agent or a command worked at the last look.
    worked: bool,
    /// Since when an agent is there that rests.
    rests: Option<Instant>,
    /// How long it may do that after Made left.
    rest_limit: Duration,
    standing: Standing,
    since_ms: i64,
    /// What the file has, and since when that is not so any more.
    written: Option<Record>,
    outdated: Option<Instant>,
    /// When it could not be written.
    failed_at: Option<Instant>,
}

impl Keep {
    /// An agent has finished, and the Made that would show it left.
    fn rests_too_long(&self, now: Instant) -> bool {
        self.left
            && self
                .rests
                .is_some_and(|since| now.saturating_duration_since(since) >= self.rest_limit)
    }

    fn next_look(&self, now: Instant, attached: bool) -> Option<Instant> {
        let rests = self.rests.filter(|_| self.left);
        let held = self.written.as_ref().is_some_and(|written| written.held);
        [
            // One that is due waits for a write, whose end nothing announces.
            rests.map(|since| (since + self.rest_limit).max(now + DRAIN_POLL)),
            self.outdated.map(|since| {
                let again = self.failed_at.map(|at| at + WRITE_AGAIN);
                again.unwrap_or(since + RECORD_AFTER)
            }),
            (attached && held).then(|| self.heard + SILENT),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn new(listener: AuthorityId) -> Self {
        Self {
            listener,
            left: false,
            heard: Instant::now(),
            worked: false,
            rests: None,
            rest_limit: LEFT_REST,
            standing: Standing::Rests,
            since_ms: crate::kept::now_ms(),
            written: None,
            outdated: None,
            failed_at: None,
        }
    }
}

/// One Git read waiting for the Git thread.
struct GitJob {
    identity: Identity,
    request_id: u64,
    command: crate::protocol::GitRead,
    directory: PathBuf,
}

struct GitDone {
    identity: Identity,
    request_id: u64,
    command: crate::protocol::GitRead,
    outcome: Result<Vec<u8>, ErrorCode>,
}

/// Git reads run on their own thread, one at a time. A `git status` of a big
/// repository takes long enough to stall the loop that relays the terminal and
/// answers every other request, and the client refreshes Git on every change
/// notification and on its periodic safety net.
struct GitReads {
    jobs: SyncSender<GitJob>,
    results: Receiver<GitDone>,
    /// The attachment epoch and root generation reads are still wanted for.
    /// A queued read of an older one is skipped before it runs, and worktree
    /// counts stop at the next worktree.
    current: Arc<GitWanted>,
}

#[derive(Default)]
struct GitWanted {
    epoch: AtomicU64,
    generation: AtomicU64,
}

impl GitWanted {
    fn set(&self, identity: Option<&Identity>) {
        let (epoch, generation) = identity.map_or((0, 0), |i| (i.epoch, i.generation));
        self.epoch.store(epoch, Ordering::Relaxed);
        self.generation.store(generation, Ordering::Relaxed);
    }
    fn wants(&self, identity: &Identity) -> bool {
        self.epoch.load(Ordering::Relaxed) == identity.epoch
            && self.generation.load(Ordering::Relaxed) == identity.generation
    }
}

/// Reads queued for the Git thread; the client never has more in flight than
/// `MAX_IN_FLIGHT`, so this only bounds a misbehaving one.
const GIT_QUEUE: usize = 64;

impl GitReads {
    /// Start the Git thread; it calls `wake` after each finished read.
    fn start(wake: Wake) -> Self {
        let (jobs, job_rx) = mpsc::sync_channel::<GitJob>(GIT_QUEUE);
        let (done_tx, results) = mpsc::channel();
        let current = Arc::new(GitWanted::default());
        let wanted = Arc::clone(&current);
        thread::spawn(move || {
            let runner = GitRunner::new();
            while let Ok(job) = job_rx.recv() {
                // Nobody waits for the read of a detached attachment or a
                // previous root: do not spend a `git status` on it.
                if !wanted.wants(&job.identity) {
                    continue;
                }
                let outcome = runner
                    .read_bytes(job.command.into(), &job.directory)
                    .map(|bytes| {
                        // The counts ride in the status read, so the client
                        // needs no read of its own for them.
                        if job.command == crate::protocol::GitRead::Status {
                            let sync = runner.read_sync(&job.directory);
                            crate::git::status_with_sync(bytes, sync.as_ref())
                        } else {
                            bytes
                        }
                    })
                    .map_err(|_| ErrorCode::Unavailable);
                let done = GitDone {
                    identity: job.identity,
                    request_id: job.request_id,
                    command: job.command,
                    outcome,
                };
                if done_tx.send(done).is_err() {
                    break;
                }
                wake();
            }
        });
        Self {
            jobs,
            results,
            current,
        }
    }
}

/// How the listener is made to fail, for tests.
#[doc(hidden)]
pub type AcceptFailure = Arc<Mutex<Option<io::ErrorKind>>>;

/// How long the end of the supervisor waits for its workers to stop git. A
/// worker looks for the end many times a second; only a filesystem that does
/// not answer makes it wait.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// How long the chat's agent has to end by itself and by request, before its
/// processes are killed.
const CHAT_END: Duration = Duration::from_secs(3);

/// Delay between the transient and the real window size of a redraw nudge.
/// Back-to-back resizes can be coalesced into one signal whose size matches
/// the old one, which applications treat as "nothing changed".
const NUDGE_STEP: Duration = Duration::from_millis(60);

/// How often a closed tab looks whether the write it waits for ended, which
/// nothing announces.
const DRAIN_POLL: Duration = Duration::from_millis(50);
/// How often a discard job that still runs is looked at: its idle time
/// counts from when it is seen to have ended.
const DISCARD_REFRESH: Duration = Duration::from_secs(1);
/// How often a child's exit is looked at while it settles (its last output
/// still on the way).
const EXIT_SETTLE_POLL: Duration = Duration::from_millis(10);

/// How long an agent that finished stays after Made left: it may begin again by
/// itself, as when a background command ends.
const LEFT_REST: Duration = Duration::from_secs(60);
/// A Made that says nothing for this long, many heartbeats, is gone:
/// its computer may have lost power.
const SILENT: Duration = Duration::from_secs(5 * 60);
/// What changes and changes back within this is not written.
const RECORD_AFTER: Duration = Duration::from_secs(1);
/// How long after a failed write of it the next one comes.
const WRITE_AGAIN: Duration = Duration::from_secs(5);

/// After a reattach the client holds only the supervisor's bounded text
/// snapshot, while the application believes its previous screen is intact and
/// repaints only what changes. Resizing the PTY to a transient size and back
/// makes it send SIGWINCH and repaint everything. The client's own follow-up
/// `TerminalResize` (reattach always opens at the default size) usually does
/// this too and then cancels the nudge, but it sends nothing when the real
/// size equals the default or the hidden tab never lays out, so the nudge is
/// the guarantee.
struct RedrawNudge {
    shrunk: bool,
    due: Instant,
}

impl Supervisor {
    pub fn create(
        first: &WireEnvelope,
        runtime: PathBuf,
        data: &Path,
        companion: &Path,
        launch: ChildLaunch,
        integration: Option<Integration>,
    ) -> Result<Self, ErrorCode> {
        let Operation::Open {
            directory,
            resume,
            rows,
            cols,
            target,
            chat,
        } = &first.operation
        else {
            return Err(ErrorCode::InvalidRequest);
        };
        first.validate().map_err(|_| ErrorCode::InvalidRequest)?;
        // A resumed session whose folder is gone was given the home folder. It
        // is what the explorer is guarded by until the tab selects a root.
        let native = crate::filesystem::native(directory)?;
        let stand_in = (resume.is_some() && launch.cwd != native)
            .then(|| crate::filesystem::remote(&launch.cwd))
            .transpose()?;
        let start = stand_in.as_ref().unwrap_or(directory);
        let filesystem = Filesystem::new(start, first.identity.generation)?;
        let uploads = Uploads::new(data.join("remote/clipboard-images"))?;
        let cwd_sink = CwdReportSink::new(&runtime).map_err(io_error)?;
        let mut launch = launch;
        let url_open = url_open_launch(&runtime, companion, &mut launch.env);
        // Helper start: spools of supervisors that are gone are swept first;
        // every live supervisor's spool stays.
        if let Some(runtime_root) = runtime.parent() {
            claude::sweep_stale_spools(runtime_root);
        }
        // The launch composition bound this tab's spool path; create it before
        // the child starts, or drop the binding so no hook writes elsewhere.
        let spool_binding = claude::spool_path(&runtime);
        let claude_spool = if launch.env.iter().any(|(key, value)| {
            key == claude::CLAUDE_SPOOL_ENV && Path::new(value) == spool_binding
        }) {
            let spool = ClaudeSpool::create(&runtime).ok();
            if spool.is_none() {
                launch
                    .env
                    .retain(|(key, _)| key != claude::CLAUDE_SPOOL_ENV);
            }
            spool
        } else {
            None
        };
        // The supervisor owns this binding. Never forward an inherited path
        // from the SSH environment to a tab.
        launch
            .env
            .retain(|(key, _)| key != codex::SPOOL_ENV && key != RESUME_TOKEN_ENV);
        let codex_program = codex::detect_codex(&made_platform::Environment::current());
        let codex_marketplace = companion
            .parent()
            .map(|path| path.join("plugins/codex-made"));
        let mut codex_tracker = codex_program
            .as_ref()
            .and_then(|_| codex::Spool::new(&runtime).ok())
            .map(|spool| codex::Tracker::new(spool, codex_program.clone()));
        let mut resume_token = None;
        if matches!(
            first.operation,
            Operation::Open {
                target: LaunchTarget::Shell | LaunchTarget::Codex,
                ..
            }
        ) {
            if let Some(tracker) = &codex_tracker {
                set_var(&mut launch.env, codex::SPOOL_ENV, tracker.spool_path());
                resume_token = ResumeToken::generate();
                if let Some(token) = &resume_token {
                    set_var(&mut launch.env, RESUME_TOKEN_ENV, token.as_env_value());
                }
            }
        }
        ensure_utf8_locale(&mut launch.env, installed_locales);
        let launch_env = launch.env.clone();
        let shell_plan = if matches!(
            first.operation,
            Operation::Open {
                target: LaunchTarget::Shell,
                ..
            }
        ) {
            let mut request =
                made_platform::PtyRequest::new(launch.program.as_os_str(), &launch.cwd);
            request.args = launch.args;
            request.env = launch.env;
            let plan =
                ShellLaunchPlan::with_cwd_sink(request, companion.into(), cwd_sink.path().into());
            launch.args = plan.request().args.clone();
            launch.env = plan.request().env.clone();
            Some(plan)
        } else {
            None
        };
        let bell = Arc::new(Bell::default());
        let mut session = if *chat {
            NativeSession::empty(*rows, *cols)
        } else {
            let child_bytes = serde_json::to_vec(&launch).map_err(io_error)?;
            publish_private(&runtime, "child.json", &child_bytes)?;
            let child_path = runtime.join("child.json");
            let options = PtyOptions::new(&launch.cwd)
                .with_shell(companion)
                .with_args([OsString::from("--child"), child_path.into_os_string()])
                .with_size(PtySize {
                    rows: *rows,
                    cols: *cols,
                })
                .with_channel_capacity(PTY_QUEUE_CHUNKS);
            NativeSession::spawn(&made_platform::host_platform(), options)?
        };
        session.vt.core.set_resume_token(resume_token);
        session.set_wake(bell.waker());
        let filesystem = filesystem.with_wake(bell.waker());
        let mut cwd_sink = cwd_sink;
        cwd_sink.set_wake(bell.waker()).map_err(io_error)?;
        let mut url_open = url_open;
        if let Some((sink, _)) = &mut url_open {
            sink.set_wake(bell.waker()).map_err(io_error)?;
        }
        if let Some(integration) = &integration {
            integration.set_wake(bell.waker());
        }
        // Grok ingestion reads only the two fixed Grok-home files and filters
        // by live ancestry against this managed PTY child. The staged grok-made
        // directory sits beside the companion executable.
        let staged = companion
            .parent()
            .map(|directory| directory.join("plugins/grok-made"));
        let environment = made_platform::Environment::current();
        let mut grok_tracker = GrokTracker::new(
            session.pid(),
            matches!(
                first.operation,
                Operation::Open {
                    target: LaunchTarget::Grok,
                    ..
                }
            ),
            grok::GrokSources {
                files: grok::GrokFiles::from_environment(&environment),
                staged,
            },
        );
        grok_tracker.set_wake(bell.waker());
        let grok_detected = grok::detect_grok(&environment).is_some();
        // Claude Code ingestion reads only this tab's spool; the listing runs
        // the detected claude under the server user's app-owned coordination.
        let mut claude_tracker = ClaudeTracker::new(
            session.pid(),
            matches!(
                first.operation,
                Operation::Open {
                    target: LaunchTarget::Claude,
                    ..
                }
            ),
            claude_spool
                .as_ref()
                .map(|spool| spool.path().to_path_buf()),
            Some(ListingWorker::new(
                grok::detect_on_path(&environment, "claude"),
                data.join("remote/claude"),
            )),
        );
        claude_tracker.set_wake(bell.waker());
        let antigravity_log = Some(data.join("antigravity/status.jsonl"));
        let antigravity_hooks = std::env::current_exe().ok().is_some_and(|exe| {
            exe.parent().is_some_and(|dir| {
                dir.join("plugins/antigravity-made/bin/made-antigravity-status")
                    .is_file()
            })
        });
        let mut antigravity_tracker = AntigravityTracker::new(
            session.pid().unwrap_or(0),
            antigravity_log,
            antigravity_hooks,
        );
        antigravity_tracker.set_wake(bell.waker());
        if let Some(tracker) = &mut codex_tracker {
            tracker.set_direct(matches!(
                first.operation,
                Operation::Open {
                    target: LaunchTarget::Codex,
                    ..
                }
            ));
            tracker.set_root(session.pid());
            tracker.set_wake(bell.waker());
        }
        let codex_setup = codex_program
            .zip(codex_marketplace)
            .map(|(program, source)| {
                let (send, receive) = mpsc::sync_channel(1);
                let data = data.to_path_buf();
                let wake = bell.waker();
                thread::spawn(move || {
                    let _ = send.send(codex::install(&program, &source, &data));
                    wake();
                });
                receive
            });
        let codex_snapshot = CodexSessionSnapshot {
            revision: 1,
            setup: if codex_setup.is_some() {
                CodexSetup::Installing
            } else {
                CodexSetup::Unknown
            },
            session: None,
            session_id: None,
        };
        let writes = WriteGate::default();
        Ok(Self {
            identity: first.identity.clone(),
            runtime,
            session,
            filesystem,
            uploads,
            saves: Saves::default(),
            git: GitRunner::new(),
            syncs: Syncs::new(&writes),
            writes,
            discards: Discards::new()?,
            write_abort: Arc::default(),
            probe: WorkProbe::default(),
            accept_fails: None,
            heavy: HeavyWork::default(),
            worktree_counts: HeavyWork::default(),
            worktree_counts_budget: WORKTREE_COUNTS_BUDGET,
            worktree_counts_payload_bytes: MAX_WORKTREE_COUNTS_PAYLOAD_BYTES,
            integration,
            grok: grok_tracker,
            grok_detected,
            claude: claude_tracker,
            _claude_spool: claude_spool,
            claude_state_pending: None,
            claude_subscribed: false,
            antigravity: antigravity_tracker,
            antigravity_state_pending: None,
            antigravity_subscribed: false,
            codex: codex_tracker,
            codex_setup,
            codex_snapshot,
            codex_state_pending: None,
            codex_subscribed: false,
            codex_sent_revision: 0,
            browser: None,
            chat: None,
            chat_end: None,
            target: *target,
            folder: start.clone(),
            ending: None,
            lease: Lease::new(Instant::now()),
            keep: Keep::new(first.identity.authority),
            attachment: None,
            attached_once: false,
            cwd_sink,
            url_open,
            url_gate: UrlRateGate::new(URL_REQUEST_WINDOW),
            shell_plan,
            shell_cwd: Some(start.clone()),
            stand_in: stand_in.clone(),
            cwd_reported: false,
            pty_size: (*rows, *cols),
            shell_target: matches!(
                first.operation,
                Operation::Open {
                    target: LaunchTarget::Shell,
                    ..
                }
            ),
            follow_up: None,
            launch_env,
            companion: companion.to_path_buf(),
            relay_tail: VecDeque::new(),
            exit_reported: false,
            redraw: None,
            closed: false,
            git_reads: GitReads::start(bell.waker()),
            bell,
            counters: None,
        })
    }

    /// Use `runner` for every read and write of this tab instead of the `git`
    /// found on `PATH`.
    #[must_use]
    pub fn with_git_runner(mut self, runner: GitRunner) -> Self {
        self.git = runner;
        self
    }

    /// Call `probe` where a worker may be interfered with, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_work_probe(mut self, probe: impl Fn(WorkPoint) + Send + Sync + 'static) -> Self {
        self.probe = WorkProbe::new(probe);
        self.discards.set_probe(self.probe.clone());
        self
    }

    /// Fail the listener while `fails` holds a kind, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_accept_failure(mut self, fails: AcceptFailure) -> Self {
        self.accept_fails = Some(fails);
        self
    }

    /// Count the passes of the supervisor loop in `passes` and those of each
    /// attachment writer in `writer_passes`, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_pass_counters(
        mut self,
        passes: Arc<AtomicU64>,
        writer_passes: Arc<AtomicU64>,
    ) -> Self {
        self.counters = Some((passes, writer_passes));
        self
    }

    /// The request bytes of this tab's discards held now, for tests.
    #[doc(hidden)]
    pub fn discard_bytes_held(&self) -> Arc<AtomicU64> {
        self.discards.bytes_held()
    }

    /// Other waits than the fixed ones, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_waits(mut self, lease: Duration, discard_idle: Duration) -> Self {
        self.lease.term = lease;
        self.discards.set_idle(discard_idle);
        self
    }

    /// End an agent that rests this long after Made left, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_left_rest(mut self, limit: Duration) -> Self {
        self.keep.rest_limit = limit;
        self
    }

    /// Override the wall-clock budget and serialized payload cap for
    /// `WorktreeCountsRead`, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn with_worktree_counts_limits(
        mut self,
        budget: Duration,
        max_payload_bytes: usize,
    ) -> Self {
        self.worktree_counts_budget = budget;
        self.worktree_counts_payload_bytes = max_payload_bytes;
        self
    }

    /// Let the host start the remote interactive shell in this attachment's
    /// terminal once the launch child ended (`StartShell`): after a launch-bar
    /// TUI's clean exit, and for the `Open shell` action of an unclean end of
    /// a TUI or of a plain shell.
    pub fn with_follow_up_shell(mut self, shell: FollowUpShell) -> Self {
        self.follow_up = Some(shell);
        self
    }

    fn install_attachment(&mut self, connection: RpcConnection) -> Result<(), ErrorCode> {
        let epoch = connection.epoch();
        let mut stream = connection.into_stream();
        // BSD/macOS accepted sockets inherit the listener's O_NONBLOCK, and
        // set_read_timeout(None) does not clear it. The attachment reader
        // relies on blocking reads: one idle nonblocking read fails
        // read_exact with EAGAIN and silently kills the attachment. Linux
        // never inherits the flag, so only macOS hosts exposed this.
        stream.set_nonblocking(false).map_err(io_error)?;
        stream
            .set_read_timeout(Some(Duration::from_secs(120)))
            .map_err(io_error)?;
        let first = read_envelope(&mut stream).map_err(io_error)?;
        // A rejected attach must be distinguishable from a dead transport.
        // Always answer with the code after the connection authenticated.
        let reject = |stream: &mut TcpStream, code: ErrorCode| {
            let frame = WireEnvelope::new(
                first.identity.clone(),
                first.request_id,
                Operation::Error { code },
            );
            let _ = write_envelope(stream, &frame);
            code
        };
        if epoch < self.identity.epoch || (self.attached_once && epoch <= self.identity.epoch) {
            return Err(reject(&mut stream, ErrorCode::Stale));
        }
        let takes_over = matches!(first.operation, Operation::TakeOver { .. });
        let mut expected = Identity {
            epoch,
            ..self.identity.clone()
        };
        if takes_over {
            // Another Made has another name for this server. The capability is
            // what lets it in.
            expected.authority = first.identity.authority;
        }
        if !transport_matches(&first.identity, &expected) || first.identity.epoch != epoch {
            return Err(reject(&mut stream, ErrorCode::Unauthorized));
        }
        let (rows, cols) = match &first.operation {
            Operation::Open { rows, cols, .. }
                if self.attachment.is_none() && epoch == self.identity.epoch =>
            {
                (*rows, *cols)
            }
            Operation::Attach { rows, cols } | Operation::TakeOver { rows, cols } => (*rows, *cols),
            _ => return Err(reject(&mut stream, ErrorCode::InvalidRequest)),
        };
        if let Err(code) = self.session.resize(rows, cols) {
            return Err(reject(&mut stream, code));
        }
        self.pty_size = (rows, cols);
        let (input_tx, input) = mpsc::sync_channel(MAX_IN_FLIGHT);
        let (data_tx, data_rx) = mpsc::sync_channel(MAX_QUEUED_CHUNKS);
        let (control_tx, control_rx) = mpsc::sync_channel(MAX_IN_FLIGHT);
        let queued = Arc::new(Bell::default());
        let output = OutputQueue {
            control: control_tx,
            data: data_tx,
            streamed: Arc::default(),
            terminal: Arc::default(),
            queued: Arc::clone(&queued),
            _closed: Arc::new(RingOnDrop(Arc::clone(&queued))),
        };
        let mut identity = first.identity.clone();
        identity.generation = self.filesystem.generation();
        let attached = WireEnvelope::new(
            first.identity.clone(),
            first.request_id,
            Operation::Attached,
        );
        // Epoch is not current until Attached is actually queued.
        output.try_send(attached).map_err(|_| ErrorCode::Limit)?;
        let snapshot = self.session.resnapshot();
        let mut reader = stream.try_clone().map_err(io_error)?;
        let writer = stream.try_clone().map_err(io_error)?;
        reader.set_read_timeout(None).map_err(io_error)?;
        made_platform::tcp_buffers::limit_tcp_buffers(&writer, MAX_QUEUED_OUTPUT);
        // Attached is queued and the new streams exist. Only then replace the
        // previous frontend and confirm the epoch.
        self.detach_frontend();
        self.identity.epoch = epoch;
        self.identity.authority = expected.authority;
        self.keep.left = false;
        self.keep.heard = Instant::now();
        if let Some(chat) = self.chat.as_ref().filter(|_| takes_over) {
            chat.pass_on();
        }
        let reattach = self.attached_once;
        self.attached_once = true;
        self.identity.generation = self.filesystem.generation();
        self.lease.renew(Instant::now());
        if let Some(integration) = &mut self.integration {
            integration.reset_attachment();
        }
        self.grok.reset_attachment();
        self.claude.reset_attachment();
        self.claude_state_pending = None;
        self.claude_subscribed = false;
        self.antigravity.reset_attachment();
        self.antigravity_state_pending = None;
        self.antigravity_subscribed = false;
        self.codex_state_pending = None;
        self.codex_subscribed = false;
        self.codex_sent_revision = 0;
        // The new attachment's resnapshot already holds what the tail carries,
        // and it has not learned that the child ended.
        self.relay_tail.clear();
        self.exit_reported = false;
        self.uploads.pending_abort_all();
        // A save the previous connection began is never completed by this one.
        self.saves.abort_all();
        let bell = Arc::clone(&self.bell);
        thread::spawn(move || {
            while let Ok(frame) = read_envelope(&mut reader) {
                if input_tx.send(frame).is_err() {
                    break;
                }
                bell.ring();
            }
            // The loop learns that the connection ended.
            drop(input_tx);
            bell.ring();
        });
        let streamed = Arc::clone(&output.streamed);
        let signals = WriterSignals {
            queued,
            drained: Some(self.bell.waker()),
            passes: self.counters.as_ref().map(|(_, writer)| Arc::clone(writer)),
        };
        let terminal = Arc::clone(&output.terminal);
        thread::spawn(move || {
            writer_loop(writer, control_rx, data_rx, &streamed, &terminal, &signals);
        });
        // A TUI cannot be assumed to repaint from a text snapshot. A shell
        // prompt is left alone unless something full-screen runs inside it.
        self.redraw =
            (reattach && (!self.shell_target || self.session.alternate_screen())).then(|| {
                RedrawNudge {
                    shrunk: false,
                    due: Instant::now(),
                }
            });
        // A new attachment starts without subscriptions: its client asks for
        // them again after the resnapshot, under its own request ids.
        self.filesystem.cancel_watch();
        self.git_reads.current.set(Some(&identity));
        self.attachment = Some(Attachment {
            stream,
            input,
            output,
            identity,
            request: first.request_id,
            watch_request: None,
            snapshot_rest: snapshot,
            snapshot_closed: false,
            cwd_pending: reattach,
            pending_relay: None,
            pending_control: Vec::new(),
            pending_stream: std::collections::VecDeque::new(),
            pending_images: std::collections::VecDeque::new(),
            pending_piece: None,
            chat: None,
        });
        Ok(())
    }

    fn detach_frontend(&mut self) {
        // Whatever the dropped connection began is gone with it: a half-sent
        // save or discard is never completed afterwards, and a started write
        // keeps running under the lease.
        self.saves.abort_all();
        self.discards.leave();
        // Nobody reads notifications while detached, and the next client
        // subscribes again after its resnapshot.
        self.filesystem.cancel_watch();
        self.git_reads.current.set(None);
        if let Some(browser) = &self.browser {
            browser.detach();
        }
        if let Some(chat) = &self.chat {
            chat.detach();
        }
        if let Some(attachment) = self.attachment.take() {
            let _ = attachment.stream.shutdown(Shutdown::Both);
            drop(attachment);
        }
    }

    pub fn with_browser(mut self, browser: Option<BrowserHost>) -> Self {
        self.browser = browser;
        self
    }

    /// Offer the chat with `agent`, whose program on this server is `program`.
    #[must_use]
    pub fn with_chat(mut self, agent: ChatAgent, program: PathBuf, home: Option<PathBuf>) -> Self {
        // What reports of the program in the terminal is not of the chat's.
        let mut environment = self.launch_env.clone();
        environment.retain(|(key, _)| {
            key != claude::CLAUDE_SPOOL_ENV && key != codex::SPOOL_ENV && key != RESUME_TOKEN_ENV
        });
        let chat = ChatHost::new(
            agent,
            Start {
                program,
                environment,
                home,
            },
        );
        chat.set_wake(self.bell.waker());
        self.chat = Some(Arc::new(chat));
        self
    }

    /// End the chat's agent beside everything else that ends.
    fn end_chat(&mut self) {
        if let Some(chat) = self.chat.take() {
            self.chat_end = thread::Builder::new()
                .name("made-chat-end".to_owned())
                .spawn(move || chat.end(CHAT_END))
                .ok();
        }
    }

    /// Do what Made wants of the terminal's program, and tell when it is done.
    fn step_chat(&mut self) {
        let Some(chat) = self.chat.clone() else {
            return;
        };
        if let Some(ending) = &self.ending {
            match ending.try_recv() {
                Err(TryRecvError::Empty) => return,
                ended => {
                    self.ending = None;
                    chat.note_changed(Ok(ended.ok().flatten()));
                }
            }
        }
        let Some(change) = chat.take_change() else {
            return;
        };
        let ChildChange::End {
            folder,
            conversation,
        } = change
        else {
            let start = chat.terminal_start(&change).ok_or(ErrorCode::Unavailable);
            let started = start.and_then(|start| self.start_program(start));
            return chat.note_changed(started.map(|()| None).map_err(|_| ()));
        };
        let Some(mut program) = self.session.take_program() else {
            return chat.note_changed(Ok(None));
        };
        self.bind_program(None);
        let (sender, ending) = mpsc::channel();
        self.ending = Some(ending);
        let bell = Arc::clone(&self.bell);
        // A thread that cannot start drops the program, which ends it.
        let _ = thread::Builder::new()
            .name("made-terminal-end".to_owned())
            .spawn(move || {
                let id = conversation.as_ref().map(|id| id.as_str());
                let mode = id.and_then(|id| chat.permission_at_end(&folder, id));
                let _ = program.terminate();
                drop(program);
                let _ = sender.send(mode.map(|mode| mode()));
                bell.ring();
            });
    }

    /// Start the tab's agent in its terminal again, on an empty screen.
    fn start_program(&mut self, start: TerminalStart) -> Result<(), ErrorCode> {
        if !self.session.has_ended() || self.shell_target {
            return Err(ErrorCode::InvalidRequest);
        }
        let mut env = self.launch_env.clone();
        let resume_token = (self.target == LaunchTarget::Codex)
            .then(ResumeToken::generate)
            .flatten();
        env.retain(|(key, _)| key != RESUME_TOKEN_ENV);
        if let Some(token) = &resume_token {
            set_var(&mut env, RESUME_TOKEN_ENV, token.as_env_value());
        }
        let launch = ChildLaunch {
            program: start.program,
            args: start.arguments,
            cwd: start.folder.clone(),
            env,
        };
        let child_bytes = serde_json::to_vec(&launch).map_err(io_error)?;
        publish_private(&self.runtime, "child-agent.json", &child_bytes)?;
        let child_path = self.runtime.join("child-agent.json").into_os_string();
        let mut arguments = vec![OsString::from("--child"), child_path];
        if !start.told.is_empty() {
            // Neither a file nor these arguments may have it.
            let pipe = made_platform::hand_over(&self.runtime, &start.told).map_err(io_error)?;
            arguments.extend(["--told".into(), pipe.into_os_string()]);
        }
        let options = PtyOptions::new(&start.folder)
            .with_shell(&self.companion)
            .with_args(arguments)
            .with_size(PtySize {
                rows: self.pty_size.0,
                cols: self.pty_size.1,
            })
            .with_channel_capacity(PTY_QUEUE_CHUNKS);
        self.session
            .restart(&made_platform::host_platform(), options)?;
        // Nothing of the program before it stays.
        let mut fresh = LEAVE_PROGRAM_MODES.to_vec();
        fresh.extend(b"\x1bc");
        self.session.observe(&fresh);
        if let Some(attachment) = &mut self.attachment {
            attachment.pending_relay = None;
        }
        self.relay_tail = VecDeque::from([fresh]);
        self.exit_reported = false;
        self.redraw = None;
        self.bind_program(self.session.pid());
        self.session.vt.core.set_resume_token(resume_token);
        Ok(())
    }

    /// What reports of the terminal is of the tab's agent as `program`, or of
    /// nothing.
    fn bind_program(&mut self, program: Option<u32>) {
        let runs = |target| program.is_some() && self.target == target;
        self.grok.rebind(program, runs(LaunchTarget::Grok));
        self.claude.rebind(program, runs(LaunchTarget::Claude));
        self.antigravity.rebind(program);
        if let Some(tracker) = &mut self.codex {
            tracker.set_direct(self.target == LaunchTarget::Codex && program.is_some());
            tracker.set_root(program);
        }
    }

    pub fn run(mut self) -> Result<(), ErrorCode> {
        let mut listener =
            RpcListener::bind(capability_bytes(&self.identity)?, self.identity.authority.0)
                .map_err(io_error)?;
        listener.set_wake(self.bell.waker()).map_err(io_error)?;
        let listener = Arc::new(listener);
        let endpoint = serde_json::to_vec(&Endpoint {
            addr: listener.local_addr().map_err(io_error)?,
        })
        .map_err(io_error)?;
        publish_private(&self.runtime, "endpoint.json", &endpoint)?;
        let (authenticated, ready) = mpsc::sync_channel(8);
        let pending = Arc::new(AtomicUsize::new(0));
        let ended = loop {
            if let Some((passes, _)) = &self.counters {
                passes.fetch_add(1, Ordering::Relaxed);
            }
            // A closed tab still owns the write it started: the supervisor
            // stays, with no client, until git finishes, a deletion has stopped
            // between two files, or the lease ends, and only then removes the
            // runtime directory.
            let draining = self.closed && self.write_running();
            if self.keep.worked {
                self.lease.renew(Instant::now());
            }
            if self.keep.rests_too_long(Instant::now()) && !self.write_running() {
                break Ok(());
            }
            if self.lease.expired(Instant::now()) || (self.closed && !draining) {
                break Ok(());
            }
            let accepted = match self.accept(&listener) {
                Ok(accepted) => accepted,
                // No client can come back. The tab ends as any other end of
                // it, with whatever it started.
                Err(error) => break Err(error),
            };
            // A source that may hold more than this pass took: the next pass
            // runs at once instead of waiting.
            let mut more = accepted.is_some();
            if let Some(stream) = accepted {
                if pending.load(Ordering::Relaxed) < 8 {
                    pending.fetch_add(1, Ordering::Relaxed);
                    let listener = Arc::clone(&listener);
                    let pending = Arc::clone(&pending);
                    let authenticated = authenticated.clone();
                    let bell = Arc::clone(&self.bell);
                    thread::spawn(move || {
                        if let Ok(connection) = listener.authenticate(stream) {
                            let _ = authenticated.try_send(connection);
                            bell.ring();
                        }
                        pending.fetch_sub(1, Ordering::Relaxed);
                    });
                }
            }
            if let Ok(connection) = ready.try_recv() {
                more = true;
                if !self.closed {
                    let _ = self.install_attachment(connection);
                }
            }
            let request = match self
                .attachment
                .as_ref()
                .map(|attachment| attachment.input.try_recv())
            {
                Some(Ok(request)) => Some(request),
                Some(Err(TryRecvError::Disconnected)) => {
                    self.detach_frontend();
                    None
                }
                _ => None,
            };
            more |= request.is_some();
            if let Some(request) = request {
                if !self.accept_request(&request) {
                    self.refuse_stale(&request);
                } else if is_heavy(&request.operation) {
                    self.submit_heavy(&request);
                } else {
                    // One that goes on is not closed by it.
                    let close = matches!(request.operation, Operation::Close)
                        || (request.operation == Operation::Leave && !self.leave());
                    match self.dispatch(&request) {
                        Ok(replies) => self.reply_all(&request, replies),
                        Err(code) => {
                            self.reply(&request, Operation::Error { code });
                        }
                    }
                    if close {
                        thread::sleep(Duration::from_millis(20));
                        self.detach_frontend();
                        // Not with a write that goes on after the close.
                        self.end_chat();
                        drop(self.browser.take());
                        if !self.write_running() {
                            break Ok(());
                        }
                    }
                }
            }
            self.poll_heavy();
            more |= self.poll_events();
            self.step_keep(Instant::now());
            if !more {
                self.bell.wait(self.next_deadline(Instant::now()));
            }
        };
        self.detach_frontend();
        self.stop_work();
        self.end_chat();
        // Ended before the terminal's program, whose commands it answers.
        drop(self.browser.take());
        let _ = self.session.terminate();
        if let Some(ending) = self.ending.take() {
            let _ = ending.recv_timeout(STOP_GRACE);
        }
        if let Some(ended) = self.chat_end.take() {
            let _ = ended.join();
        }
        self.await_work();
        if let Some(integration) = &self.integration {
            let _ = integration.verify_config();
        }
        let _ = fs::remove_dir_all(&self.runtime);
        made_platform::orphans::collect_dead_children();
        ended
    }

    fn accept(&self, listener: &RpcListener) -> Result<Option<TcpStream>, ErrorCode> {
        let failure = self
            .accept_fails
            .as_ref()
            .and_then(|fails| fails.lock().ok().and_then(|kind| *kind));
        let accepted = failure.map_or_else(|| listener.accept(), |kind| Err(kind.into()));
        match accepted {
            // A client that gave up before it was accepted, or a signal: the
            // next one can still come.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(None)
            }
            accepted => accepted.map_err(io_error),
        }
    }

    /// The supervisor ends: tell every worker to stop git and its children,
    /// before anything else is waited for.
    fn stop_work(&self) {
        self.write_abort.store(true, Ordering::SeqCst);
        self.discards.stop_deletion();
    }

    /// Wait until every worker has stopped, because the process that would
    /// stop git ends next.
    fn await_work(&self) {
        let limit = Instant::now() + STOP_GRACE;
        while (self.write_running() || self.discards.working()) && Instant::now() < limit {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn accept_request(&self, request: &WireEnvelope) -> bool {
        transport_matches(&request.identity, &self.identity)
            && (request.identity.generation == self.identity.generation
                || generation_exempt(&request.operation))
    }

    /// The refusal of a request of another root generation. It carries the one
    /// the tab is at, so that a client that missed the answer to a root change
    /// can select a root again; it makes no request of the old one acceptable.
    fn refuse_stale(&mut self, request: &WireEnvelope) {
        let mut identity = request.identity.clone();
        if transport_matches(&identity, &self.identity) {
            identity.generation = self.identity.generation;
        }
        self.enqueue(WireEnvelope::new(
            identity,
            request.request_id,
            Operation::Error {
                code: ErrorCode::Stale,
            },
        ));
    }

    /// Whether `operation` went out as given; false when `request` got an
    /// `Error` instead, which ends its reply.
    fn reply(&mut self, request: &WireEnvelope, operation: Operation) -> bool {
        let (response, as_given) = reply_frame(request, operation);
        self.enqueue(response);
        as_given
    }

    fn reply_all(&mut self, request: &WireEnvelope, replies: Vec<Operation>) {
        if replies.len() > 1 && replies.first().is_some_and(is_streamed) {
            self.reply_stream(request, replies);
        } else {
            for operation in replies {
                if !self.reply(request, operation) {
                    break;
                }
            }
        }
    }

    /// Queue a chunked reply in order, holding back what the data lane cannot
    /// take yet. A reply that cannot be held at all is refused as one error,
    /// never delivered in part.
    fn reply_stream(&mut self, request: &WireEnvelope, replies: Vec<Operation>) {
        let image = replies.first().is_some_and(is_image);
        let Some(attachment) = self.attachment.as_mut() else {
            return;
        };
        let held = if image {
            &mut attachment.pending_images
        } else {
            &mut attachment.pending_stream
        };
        if held.len() + replies.len() > MAX_PENDING_STREAM {
            self.reply(
                request,
                Operation::Error {
                    code: ErrorCode::Limit,
                },
            );
            return;
        }
        for operation in replies {
            let (frame, as_given) = reply_frame(request, operation);
            held.push_back(frame);
            if !as_given {
                break;
            }
        }
        self.flush_stream();
    }

    fn flush_stream(&mut self) {
        let Some(attachment) = self.attachment.as_mut() else {
            return;
        };
        while attachment.output.streamed.load(Ordering::Relaxed) < MAX_STREAMED {
            let held = if attachment.pending_stream.is_empty() {
                &mut attachment.pending_images
            } else {
                &mut attachment.pending_stream
            };
            let Some(frame) = held.pop_front() else {
                return;
            };
            match attachment.output.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(frame)) => {
                    held.push_front(frame);
                    return;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.detach_frontend();
                    return;
                }
            }
        }
    }

    /// A client reads one image of a document, and one media file, at a time:
    /// what is still held of the read this one replaces is not sent. Nothing
    /// says so, as that would overtake the frames of it that were.
    fn drop_replaced_image(&mut self, request: &WireEnvelope) {
        let media = matches!(request.operation, Operation::MediaRead { .. });
        if let Some(attachment) = self.attachment.as_mut() {
            attachment
                .pending_images
                .retain(|frame| matches!(frame.operation, Operation::MediaResult { .. }) != media);
        }
    }

    /// Full is backpressure: keep the frontend. Only a disconnected queue drops it.
    /// Whether the frame is on its way: queued, or parked until the queue has room.
    fn enqueue(&mut self, frame: WireEnvelope) -> bool {
        let Some(attachment) = self.attachment.as_mut() else {
            return false;
        };
        match attachment.output.try_send(frame) {
            Ok(()) => true,
            Err(TrySendError::Full(frame)) => {
                if attachment.pending_control.len() < MAX_IN_FLIGHT {
                    attachment.pending_control.push(frame);
                    true
                } else {
                    false
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                self.detach_frontend();
                false
            }
        }
    }

    fn dispatch(&mut self, request: &WireEnvelope) -> Result<Vec<Operation>, ErrorCode> {
        use Operation::*;
        let reply = match &request.operation {
            Capabilities => CapabilitiesResult {
                capabilities: crate::protocol::Capabilities {
                    opencode: self.integration.is_some(),
                    shell_cwd: self
                        .shell_plan
                        .as_ref()
                        .is_some_and(|plan| plan.capability().is_supported()),
                    // Honest runtime detection. tmux stays false on the wire.
                    grok: self.grok_detected,
                    codex: true,
                    start_shell: true,
                    browser: self.browser.is_some(),
                    chat: self.chat.as_ref().map_or(0, |_| chat_link::VERSION),
                    leave: true,
                    watch_dirs: true,
                    editing: true,
                    media: true,
                    file_ops: true,
                    git_diff: true,
                    git_branches: true,
                    git_branch_delete: true,
                    git_discard: true,
                    git_history: true,
                    git_worktrees: true,
                    sync: true,
                    document_image: true,
                    link_resolve: true,
                    outside_read: true,
                    tui_roots: made_platform::PathsInputs::from_env(
                        made_platform::PlatformFamily::current(),
                    )
                    .home
                    .map(|home| {
                        crate::filesystem::tui_read_roots(
                            &home,
                            &made_platform::Environment::current(),
                        )
                    })
                    .unwrap_or_default(),
                    ..crate::protocol::Capabilities::new(
                        current_target()?,
                        env!("CARGO_PKG_VERSION"),
                    )
                },
            },
            Heartbeat => {
                self.lease.renew(Instant::now());
                self.keep.heard = Instant::now();
                Ack
            }
            Leave if self.keep.left => Left,
            Leave | Close => {
                self.closed = true;
                self.discards.stop_deletion();
                Closed {
                    confirmed: self.session.terminate(),
                    write_continues: self.writes.continues_after_close(),
                }
            }
            RootValidate { path } => self.filesystem.validate_root(path)?,
            RootSelect { path } => {
                let result = self.filesystem.select(path)?;
                self.uploads.pending_abort_all();
                self.saves.abort_all();
                self.discards.leave();
                self.identity.generation = self.filesystem.generation();
                if let Some(attachment) = &mut self.attachment {
                    attachment.identity.generation = self.identity.generation;
                    attachment.watch_request = None;
                    self.git_reads.current.set(Some(&attachment.identity));
                }
                result
            }
            List { path } => return self.filesystem.list(path),
            Preview { path, grant } | Refresh { path, grant } => {
                return self.filesystem.preview_with_grant(path, grant.as_ref())
            }
            Watch { path } => {
                self.filesystem.watch(path)?;
                if let Some(attachment) = &mut self.attachment {
                    attachment.watch_request = Some(request.request_id);
                }
                Changed { path: path.clone() }
            }
            WatchDir { path } => match self.filesystem.watch_dir(path, request.request_id)? {
                WatchOutcome::Live => Changed { path: path.clone() },
                // Established on the watcher thread, never on this loop; the
                // acknowledgement follows from `poll_events`.
                WatchOutcome::Pending => return Ok(vec![]),
            },
            UnwatchDir { path } => {
                self.filesystem.unwatch_dir(path);
                Ack
            }
            Rescan { path } => {
                self.filesystem.list(path)?;
                Changed { path: path.clone() }
            }
            DocumentOpen { path, grant } => {
                return self.filesystem.document_with_grant(path, grant.as_ref())
            }
            MediaRead { path, grant } => {
                self.drop_replaced_image(request);
                return self.filesystem.media_with_grant(path, grant.as_ref());
            }
            DocumentImageRead {
                document,
                target,
                owner,
                grant,
            } => {
                self.drop_replaced_image(request);
                return self.filesystem.document_image_with_grant(
                    document,
                    target,
                    owner.as_ref(),
                    grant.as_ref(),
                );
            }
            LinkResolve {
                document,
                target,
                owner,
                grant,
            } => self.filesystem.resolve_link_with_grant(
                document,
                target,
                owner.as_ref(),
                grant.as_ref(),
            )?,
            SaveBegin {
                save_id,
                path,
                expected,
                overwrite,
                owner,
                total,
            } => {
                self.saves.begin(
                    *save_id,
                    PendingSave {
                        path: path.clone(),
                        expected: *expected,
                        overwrite: *overwrite,
                        owner: owner.clone(),
                        total: *total,
                        bytes: Vec::new(),
                    },
                )?;
                Ack
            }
            SaveChunk {
                save_id,
                offset,
                data,
            } => {
                self.saves.chunk(*save_id, *offset, data)?;
                Ack
            }
            SaveCommit { save_id } => {
                let pending = self.saves.commit(*save_id)?;
                SaveResult {
                    save_id: *save_id,
                    outcome: self.filesystem.save(&pending),
                }
            }
            SaveAbort { save_id } => {
                self.saves.abort(*save_id);
                Ack
            }
            FileCreate {
                folder,
                name,
                directory,
            } => FileOpResult {
                reply: self.filesystem.create(folder, name, *directory),
            },
            FileRename { path, name } => FileOpResult {
                reply: self.filesystem.rename(path, name),
            },
            FileMove { path, destination } => FileOpResult {
                reply: self.filesystem.move_entry(path, destination),
            },
            RetainRoot { owner } => {
                self.filesystem.retain_root(owner)?;
                Ack
            }
            ReleaseRoot => {
                self.filesystem.release_root();
                Ack
            }
            BranchWriteStart { write } => self.start_branch_write(write),
            SyncStart {
                op,
                automatic_bound_secs,
            } => self.syncs.start(
                &self.git,
                self.filesystem.root().to_path_buf(),
                op,
                *automatic_bound_secs,
                &self.write_abort,
                &self.probe,
            ),
            SyncStatus { sync_id } => SyncProgress {
                sync_id: *sync_id,
                state: self.syncs.state(*sync_id),
            },
            BranchWriteStatus { write_id } => BranchWriteState {
                write_id: *write_id,
                state: self.writes.branch_state(*write_id),
            },
            DiscardBegin {
                transfer_id,
                verb,
                root,
                toplevel,
                paths,
                parts,
                total,
            } => {
                let current = crate::filesystem::remote(self.filesystem.root())?;
                self.discards.begin(
                    &Begin {
                        transfer_id: *transfer_id,
                        verb: *verb,
                        root,
                        toplevel,
                        paths: *paths,
                        parts: *parts,
                        total: *total,
                    },
                    &current,
                    Instant::now(),
                )?;
                Ack
            }
            DiscardChunk {
                transfer_id,
                part,
                data,
            } => {
                self.discards
                    .chunk(*transfer_id, *part, data, Instant::now())?;
                Ack
            }
            DiscardAbort { transfer_id } => {
                self.discards.abort_transfer(*transfer_id);
                Ack
            }
            DiscardStart { transfer_id } => self.discards.start(
                *transfer_id,
                self.filesystem.worker_view(),
                self.git.clone(),
                &self.writes,
                &self.write_abort,
                Instant::now(),
            )?,
            DiscardStatus { job_id } => DiscardState {
                job_id: *job_id,
                state: self.discards.state(*job_id, &self.writes, Instant::now()),
            },
            DiscardRead { job_id, part } => DiscardPart {
                job_id: *job_id,
                part: *part,
                data: self.discards.read(*job_id, *part, Instant::now())?,
            },
            DiscardCancel { job_id } => {
                self.discards.cancel(*job_id)?;
                Ack
            }
            WriteQuery => WriteRunning {
                running: self.writes.running(),
            },
            GitRead { command } => {
                // Answered from `poll_events` when the Git thread is done.
                self.git_reads
                    .jobs
                    .try_send(GitJob {
                        identity: request.identity.clone(),
                        request_id: request.request_id,
                        command: *command,
                        directory: self.filesystem.root().to_path_buf(),
                    })
                    .map_err(|error| match error {
                        // The queue is full: back-pressure, ask again.
                        TrySendError::Full(_) => ErrorCode::Limit,
                        // The Git thread is gone: say so, do not look busy.
                        TrySendError::Disconnected(_) => ErrorCode::Unavailable,
                    })?;
                return Ok(vec![]);
            }
            SessionState => self
                .integration
                .as_ref()
                .ok_or(ErrorCode::Unavailable)?
                .state()?,
            GrokState => self.grok.state(),
            CodexState => {
                self.codex_subscribed = true;
                if !self
                    .attachment
                    .as_ref()
                    .is_some_and(|attachment| attachment.snapshot_closed)
                {
                    self.codex_state_pending = Some(request.clone());
                    return Ok(vec![]);
                }
                CodexSnapshot {
                    snapshot: self.codex_snapshot.clone(),
                }
            }
            AntigravityState => {
                self.antigravity_subscribed = true;
                if !self
                    .attachment
                    .as_ref()
                    .is_some_and(|attachment| attachment.snapshot_closed)
                {
                    self.antigravity_state_pending = Some(request.clone());
                    return Ok(vec![]);
                }
                self.antigravity.state()
            }
            ClaudeState => {
                self.claude_subscribed = true;
                // Answered only after the completing resnapshot frame.
                if !self
                    .attachment
                    .as_ref()
                    .is_some_and(|attachment| attachment.snapshot_closed)
                {
                    self.claude_state_pending = Some(request.clone());
                    return Ok(vec![]);
                }
                self.claude.state()
            }
            ClaudeTrigger => {
                self.claude.trigger();
                Ack
            }
            Focus { session_id } => {
                self.integration
                    .as_mut()
                    .ok_or(ErrorCode::Unavailable)?
                    .focus(request.request_id, session_id)?;
                return Ok(vec![]);
            }
            TerminalInput { data } => {
                self.session.write(data.as_bytes())?;
                if let Some(browser) = &self.browser {
                    if data.as_bytes().contains(&b'\r') {
                        browser.note_enter();
                    }
                }
                Ack
            }
            TerminalResize { rows, cols } => {
                // A real resize signals the child itself.
                self.session.resize(*rows, *cols)?;
                self.pty_size = (*rows, *cols);
                self.redraw = None;
                Ack
            }
            BrowserLink { credit, data } => {
                let Some(browser) = &self.browser else {
                    return Ok(Vec::new());
                };
                let link = browser.link().unwrap_or_else(|| {
                    let bell = Arc::clone(&self.bell);
                    let link = crate::browser_link::HostLink::new(move || bell.ring());
                    browser.attach(link.clone());
                    link
                });
                // Nonsense in it ends the channel, not the tab.
                let _ = link.accept(*credit, data.as_bytes());
                return Ok(Vec::new());
            }
            ChatLink {
                channel,
                credit,
                data,
            } => {
                let (Some(chat), Some(attachment)) = (&self.chat, &mut self.attachment) else {
                    return Ok(Vec::new());
                };
                let known = attachment.chat.as_ref().map_or(0, |known| known.number);
                if *channel > known {
                    let bell = Arc::clone(&self.bell);
                    let link = chat_link::HostLink::new(move || bell.ring());
                    chat.attach(link.clone());
                    attachment.chat = Some(chat_link::Carried::new(*channel, link));
                }
                if let Some(carried) = &mut attachment.chat {
                    carried.accept(*channel, *credit, data.as_bytes());
                }
                return Ok(Vec::new());
            }
            StartShell {
                directory,
                fallback,
            } => ShellStarted {
                path: self.start_follow_up_shell(directory, fallback)?,
            },
            UploadBegin { upload_id, total } => {
                self.uploads.begin(*upload_id, *total)?;
                Ack
            }
            UploadChunk {
                upload_id,
                offset,
                data,
            } => {
                self.uploads.chunk(*upload_id, *offset, data)?;
                Ack
            }
            UploadCommit { upload_id } => UploadResult {
                upload_id: *upload_id,
                path: self.uploads.commit(*upload_id)?,
            },
            UploadAbort { upload_id } => {
                self.uploads.abort(*upload_id);
                Ack
            }
            Cancel { request_id } => {
                // A request not yet started never runs; one that runs is
                // not stopped (git is never killed) but is not answered.
                for work in [&mut self.heavy, &mut self.worktree_counts] {
                    work.queue
                        .retain(|(queued, _)| queued.request_id != *request_id);
                    if work.running == Some(*request_id) {
                        work.running_cancelled.store(true, Ordering::Relaxed);
                    }
                }
                if let Some(attachment) = &mut self.attachment {
                    for held in [
                        &mut attachment.pending_stream,
                        &mut attachment.pending_images,
                    ] {
                        held.retain(|frame| frame.request_id != *request_id);
                    }
                    if attachment.watch_request == Some(*request_id) {
                        attachment.watch_request = None;
                        self.filesystem.cancel_watch();
                    }
                }
                self.filesystem.cancel_watch_request(*request_id);
                if let Some(integration) = &mut self.integration {
                    integration.cancel(*request_id);
                }
                Ack
            }
            _ => return Err(ErrorCode::InvalidRequest),
        };
        Ok(vec![reply])
    }

    fn submit_heavy(&mut self, request: &WireEnvelope) {
        // Re-reading the diff of a file, or sibling worktree counts, replaces
        // the read still waiting for it: the newest answer is the one wanted,
        // and the replaced request is told it is stale.
        match &request.operation {
            Operation::DiffRead { path, .. } => {
                let mut replaced = Vec::new();
                self.heavy
                    .queue
                    .retain(|(queued, _)| match &queued.operation {
                        Operation::DiffRead {
                            path: queued_path, ..
                        } if queued_path == path => {
                            replaced.push(queued.clone());
                            false
                        }
                        _ => true,
                    });
                for old in replaced {
                    self.reply(
                        &old,
                        Operation::Error {
                            code: ErrorCode::Stale,
                        },
                    );
                }
            }
            Operation::WorktreeCountsRead => {
                for (old, _) in std::mem::take(&mut self.worktree_counts.queue) {
                    self.reply(
                        &old,
                        Operation::Error {
                            code: ErrorCode::Stale,
                        },
                    );
                }
            }
            _ => {}
        }
        let counts = matches!(request.operation, Operation::WorktreeCountsRead);
        if self.heavy_work(counts).queue.len() >= MAX_HEAVY_QUEUED {
            self.reply(
                request,
                Operation::Error {
                    code: ErrorCode::Limit,
                },
            );
            return;
        }
        let files = self.filesystem.worker_view();
        self.heavy_work(counts)
            .queue
            .push_back((request.clone(), files));
        self.start_heavy(counts);
    }

    /// The worker of the worktree counts, or the one of every other heavy
    /// request.
    fn heavy_work(&mut self, counts: bool) -> &mut HeavyWork {
        if counts {
            &mut self.worktree_counts
        } else {
            &mut self.heavy
        }
    }

    fn start_heavy(&mut self, counts: bool) {
        let work = self.heavy_work(counts);
        if work.running.is_some() {
            return;
        }
        let Some((request, files)) = work.queue.pop_front() else {
            return;
        };
        work.running = Some(request.request_id);
        work.running_cancelled = Arc::default();
        let cancelled = Arc::clone(&work.running_cancelled);
        let sender = work.sender.clone();
        let current = Arc::clone(&self.git_reads.current);
        let git = self.git.clone();
        let bell = Arc::clone(&self.bell);
        let worktree_counts_budget = self.worktree_counts_budget;
        let worktree_counts_payload_bytes = self.worktree_counts_payload_bytes;
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_heavy(
                    &files,
                    &git,
                    &request.operation,
                    worktree_counts_budget,
                    worktree_counts_payload_bytes,
                    &|| !cancelled.load(Ordering::Relaxed) && current.wants(&request.identity),
                )
            }))
            .unwrap_or(Err(ErrorCode::Unavailable));
            let _ = sender.send((request, result));
            bell.ring();
        });
    }

    /// Answer finished heavy requests. An answer for a connection that is gone
    /// is dropped: the client that asked has already treated it as lost.
    fn poll_heavy(&mut self) {
        for counts in [false, true] {
            while let Ok((request, result)) = self.heavy_work(counts).results.try_recv() {
                let work = self.heavy_work(counts);
                work.running = None;
                let cancelled = work.running_cancelled.load(Ordering::Relaxed);
                if !cancelled
                    && self.attachment.is_some()
                    && transport_matches(&request.identity, &self.identity)
                {
                    match result {
                        Ok(replies) => self.reply_all(&request, replies),
                        Err(code) => {
                            self.reply(&request, Operation::Error { code });
                        }
                    }
                }
                self.start_heavy(counts);
            }
        }
    }

    fn write_running(&self) -> bool {
        self.writes.running().is_some()
    }

    /// Start one branch write on its own thread and acknowledge at once. Git
    /// is never held to a time limit and keeps running when the client
    /// detaches; only the end of the supervisor stops it. A second write while
    /// one runs, a discard included, starts nothing.
    fn start_branch_write(&mut self, write: &BranchWrite) -> Operation {
        let slot = match self.writes.start(WriteKind::Branch) {
            Ok(slot) => slot,
            Err(running) => {
                return Operation::BranchWriteStarted {
                    write_id: running,
                    fresh: false,
                };
            }
        };
        let id = slot.id();
        let runner = self.git.clone();
        let abort = Arc::clone(&self.write_abort);
        let root = self.filesystem.root().to_path_buf();
        let write = write.clone();
        let probe = self.probe.clone();
        let started = thread::Builder::new()
            .name("made-branch-write".to_owned())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    probe.at(WorkPoint::BeforeWrite(WriteKind::Branch));
                    runner.write_branch_with(
                        &root,
                        &write,
                        &WriteControl {
                            soft_deadline: None,
                            on_pending: None,
                            abort: Some(&abort),
                        },
                    )
                }))
                .unwrap_or_else(|_| BranchOutcome::Unavailable {
                    reason: "Something failed on the server; the branch is unknown until it is read again."
                        .to_owned(),
                });
                slot.finish_branch(outcome);
            });
        match started {
            Ok(_) => Operation::BranchWriteStarted {
                write_id: id,
                fresh: true,
            },
            Err(_) => Operation::Error {
                code: ErrorCode::Unavailable,
            },
        }
    }

    /// Start the remote interactive shell in this terminal after the launch
    /// child exited, keeping the screen and scrollback it left. The shell runs
    /// at the terminal's current size in `directory`, or in `fallback` when
    /// that is not a usable directory on this server, or where the program
    /// was started when both are gone; the directory it starts
    /// in is returned. The child's last output and the reset of the modes it
    /// may have left set reach the client before the shell's own output.
    fn start_follow_up_shell(
        &mut self,
        directory: &RemotePath,
        fallback: &RemotePath,
    ) -> Result<RemotePath, ErrorCode> {
        // Only a child known to have ended is replaced: a shell already
        // running here, whether this request or `Terminal SSH` started it,
        // stays, and so does a child whose state the monitor lost.
        if !self.session.has_ended() {
            return Err(ErrorCode::InvalidRequest);
        }
        let (program, args, extra) = self
            .follow_up
            .as_ref()
            .map(|shell| (shell.program.clone(), shell.args.clone(), shell.env.clone()))
            .ok_or(ErrorCode::Unavailable)?;
        let (path, cwd) = [directory, fallback]
            .into_iter()
            .chain(self.stand_in.as_ref())
            .find_map(|candidate| {
                let native = crate::filesystem::native(candidate).ok()?;
                fs::metadata(&native)
                    .is_ok_and(|metadata| metadata.is_dir())
                    .then(|| (candidate.clone(), native))
            })
            .ok_or(ErrorCode::Unavailable)?;
        // The environment a fresh `Terminal SSH` shell gets: the launch's own,
        // with what a shell launch has beyond it.
        let mut env = self.launch_env.clone();
        for (key, value) in extra {
            set_var(&mut env, key, value);
        }
        // A shell launch owns the OpenCode integration; start the one a Grok
        // Build or Claude Code launch did not. A failed start leaves the
        // terminal without it, as at a shell launch.
        if self.integration.is_none() {
            if let Some(start) = self
                .follow_up
                .as_mut()
                .and_then(|shell| shell.integration.take())
            {
                self.integration = start();
                if let Some(integration) = &self.integration {
                    integration.set_wake(self.bell.waker());
                }
            }
        }
        if let Some(integration) = &self.integration {
            let (key, value) = integration.environment();
            set_var(&mut env, key, value);
        }
        // The Claude Code spool binding needs the tab's spool; create it when
        // the launch had none, or drop the binding, as at a shell launch.
        let binding = claude::spool_path(&self.runtime);
        if self._claude_spool.is_none()
            && env
                .iter()
                .any(|(key, value)| key == claude::CLAUDE_SPOOL_ENV && Path::new(value) == binding)
        {
            match ClaudeSpool::create(&self.runtime) {
                Ok(spool) => {
                    // Bound now, so a start that fails below and is retried
                    // finds the tracker reading it.
                    self._claude_spool = Some(spool);
                    self.claude.bind_spool(binding);
                }
                Err(_) => env.retain(|(key, _)| key != claude::CLAUDE_SPOOL_ENV),
            }
        }
        env.retain(|(key, _)| key != codex::SPOOL_ENV && key != RESUME_TOKEN_ENV);
        let resume_token = self.codex.as_ref().and_then(|tracker| {
            set_var(&mut env, codex::SPOOL_ENV, tracker.spool_path());
            let token = ResumeToken::generate()?;
            set_var(&mut env, RESUME_TOKEN_ENV, token.as_env_value());
            Some(token)
        });
        let mut request = made_platform::PtyRequest::new(program.as_os_str(), &cwd);
        request.args = args;
        request.env = env;
        let plan = ShellLaunchPlan::with_cwd_sink(
            request,
            self.companion.clone(),
            self.cwd_sink.path().into(),
        );
        let launch = ChildLaunch {
            program,
            args: plan.request().args.clone(),
            cwd: cwd.clone(),
            env: plan.request().env.clone(),
        };
        let child_bytes = serde_json::to_vec(&launch).map_err(io_error)?;
        publish_private(&self.runtime, "child-shell.json", &child_bytes)?;
        let options = PtyOptions::new(&cwd)
            .with_shell(&self.companion)
            .with_args([
                OsString::from("--child"),
                self.runtime.join("child-shell.json").into_os_string(),
            ])
            .with_size(PtySize {
                rows: self.pty_size.0,
                cols: self.pty_size.1,
            })
            .with_channel_capacity(PTY_QUEUE_CHUNKS);
        let pieces = self
            .session
            .restart(&made_platform::host_platform(), options)?;
        // What the old child printed last may still wait for the client.
        if let Some(bytes) = self
            .attachment
            .as_mut()
            .and_then(|attachment| attachment.pending_relay.take())
        {
            self.relay_tail.push_back(bytes);
        }
        self.relay_tail.extend(pieces);
        self.shell_plan = Some(plan);
        self.exit_reported = false;
        self.shell_target = true;
        if let Some(browser) = &self.browser {
            browser.forget_program();
        }
        self.shell_cwd = Some(path.clone());
        self.redraw = None;
        // Output and state of the exited child belong to it alone.
        self.grok.rebind(self.session.pid(), false);
        self.claude.rebind(self.session.pid(), false);
        self.session.vt.core.set_resume_token(resume_token);
        if let Some(tracker) = &mut self.codex {
            tracker.set_direct(false);
            tracker.set_root(self.session.pid());
        }
        Ok(path)
    }

    fn step_redraw_nudge(&mut self) {
        let Some(nudge) = &mut self.redraw else {
            return;
        };
        if self.attachment.is_none() {
            // The frontend left between the two sizes: do not strand the child.
            if nudge.shrunk {
                let (rows, cols) = self.pty_size;
                let _ = self.session.resize_pty_only(rows, cols);
            }
            self.redraw = None;
            return;
        }
        if Instant::now() < nudge.due {
            return;
        }
        let (rows, cols) = self.pty_size;
        if nudge.shrunk {
            let _ = self.session.resize_pty_only(rows, cols);
            self.redraw = None;
            return;
        }
        nudge.shrunk = true;
        nudge.due = Instant::now() + NUDGE_STEP;
        let transient = if rows > 1 { rows - 1 } else { rows + 1 };
        if self.session.resize_pty_only(transient, cols).is_err() {
            self.redraw = None;
        }
    }

    /// Forward this tab's URL requests to the attached client. A request is
    /// acknowledged only once its frame is queued for an attachment whose
    /// resnapshot completed; while detached it is refused and dropped, never
    /// queued for a later attach, so nothing is replayed.
    fn poll_url_requests(&mut self) {
        let Some((sink, token)) = self.url_open.as_mut() else {
            return;
        };
        let requests = sink.poll();
        let token = token.clone();
        for request in requests {
            let attached = self
                .attachment
                .as_ref()
                .is_some_and(|attachment| attachment.snapshot_closed);
            if !token.matches(request.token()) || !attached {
                request.reject();
                continue;
            }
            let mut gate =
                std::mem::replace(&mut self.url_gate, UrlRateGate::new(URL_REQUEST_WINDOW));
            let url = request.url().clone();
            let acked = url_request_acked(&mut gate, &url, Instant::now(), || {
                self.forward_url(url.as_str().to_owned())
            });
            self.url_gate = gate;
            if acked {
                request.accept();
            } else {
                request.reject();
            }
        }
    }

    fn forward_url(&mut self, url: String) -> bool {
        let Some(attachment) = self.attachment.as_mut() else {
            return false;
        };
        let frame = WireEnvelope::new(
            attachment.identity.clone(),
            attachment.request,
            Operation::OpenUrlRequest { url },
        );
        match attachment.output.try_send(frame) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => false,
            Err(TrySendError::Disconnected(_)) => {
                self.detach_frontend();
                false
            }
        }
    }

    /// One pass over every source the loop does not wait on alone. True when
    /// a source stopped at its bound with more left.
    fn poll_events(&mut self) -> bool {
        self.discards.expire(Instant::now());
        self.step_chat();
        self.step_redraw_nudge();
        self.poll_url_requests();
        let previous_cwd = self.shell_cwd.clone();
        if let Ok(Some(bytes)) = self.cwd_sink.poll() {
            if let Ok(path) = RemotePath::new(bytes) {
                if let Ok(native) = crate::filesystem::native(&path) {
                    if let Ok(guard) = made_explorer::paths::PathGuard::new(native) {
                        self.shell_cwd = crate::filesystem::remote(guard.root()).ok();
                        self.cwd_reported = self.cwd_reported || self.shell_cwd.is_some();
                    }
                }
            }
        }
        // Bounded Grok ingestion runs every pass, attached or not; pushes are
        // dropped by `enqueue` while detached and rebuilt after re-attach.
        let child_alive = self.session.is_running();
        let grok_pushes = self.grok.tick(Instant::now(), child_alive);
        if let Some(attachment) = &self.attachment {
            let identity = attachment.identity.clone();
            let request = attachment.request;
            for operation in grok_pushes {
                self.enqueue(WireEnvelope::new(identity.clone(), request, operation));
            }
        }
        self.flush_attachment();
        // Claude Code state is kept while detached and reaches the client only
        // after the completing resnapshot frame, as a fresh snapshot rather
        // than a replay of what happened meanwhile.
        let deliver = self.claude_subscribed
            && self
                .attachment
                .as_ref()
                .is_some_and(|attachment| attachment.snapshot_closed);
        let claude_pushes = self.claude.tick(Instant::now(), deliver);
        if deliver {
            if let Some(attachment) = &self.attachment {
                let identity = attachment.identity.clone();
                let request = attachment.request;
                for operation in claude_pushes {
                    self.enqueue(WireEnvelope::new(identity.clone(), request, operation));
                }
            }
            // The deferred reply follows this pass's pushes on the same lane
            // and carries a newer revision than any of them.
            if let Some(request) = self.claude_state_pending.take() {
                let state = self.claude.state();
                self.reply(&request, state);
            }
        }
        let agy_deliver = self.antigravity_subscribed
            && self
                .attachment
                .as_ref()
                .is_some_and(|attachment| attachment.snapshot_closed);
        let agy_pushes = self.antigravity.tick(Instant::now(), agy_deliver);
        if agy_deliver {
            if let Some(attachment) = &self.attachment {
                let identity = attachment.identity.clone();
                let request = attachment.request;
                for operation in agy_pushes {
                    self.enqueue(WireEnvelope::new(identity.clone(), request, operation));
                }
            }
            if let Some(request) = self.antigravity_state_pending.take() {
                let state = self.antigravity.state();
                self.reply(&request, state);
            }
        }
        let more = self.observe_pty();
        self.poll_codex(Instant::now());
        if self.attachment.is_none() {
            if let Some(integration) = &mut self.integration {
                integration.poll();
            }
            return more;
        }
        let restore_cwd = self.cwd_reported
            && self.attachment.as_mut().is_some_and(|attachment| {
                attachment.snapshot_closed && std::mem::take(&mut attachment.cwd_pending)
            });
        if previous_cwd != self.shell_cwd || restore_cwd {
            if let Some(path) = self.shell_cwd.clone() {
                if let Some(attachment) = &self.attachment {
                    let frame = WireEnvelope::new(
                        attachment.identity.clone(),
                        attachment.request,
                        Operation::ShellCwd { path },
                    );
                    // An older folder still waiting would arrive after it.
                    if let Some(attachment) = &mut self.attachment {
                        attachment
                            .pending_control
                            .retain(|frame| !matches!(frame.operation, Operation::ShellCwd { .. }));
                    }
                    // A queue full of output has no room: sent on a later pass.
                    if !self.enqueue(frame) {
                        if let Some(attachment) = &mut self.attachment {
                            attachment.cwd_pending = true;
                        }
                    }
                }
            }
        }
        let change = self.filesystem.poll_change();
        if let Some(operation) = change {
            if let Some(attachment) = &self.attachment {
                if let Some(id) = attachment.watch_request {
                    let frame = WireEnvelope::new(attachment.identity.clone(), id, operation);
                    self.enqueue(frame);
                }
            }
        }
        // Git reads the Git thread finished. One of a previous attachment
        // (another epoch) is dropped, never sent to the current client.
        while let Ok(done) = self.git_reads.results.try_recv() {
            let Some(attachment) = &self.attachment else {
                continue;
            };
            if !transport_matches(&done.identity, &attachment.identity) {
                continue;
            }
            let operations = match done.outcome {
                Ok(bytes) => chunk_git(done.command, &bytes),
                Err(code) => vec![Operation::Error { code }],
            };
            for operation in operations {
                self.enqueue(WireEnvelope::new(
                    done.identity.clone(),
                    done.request_id,
                    operation,
                ));
            }
        }
        // `WatchDir` registrations that finished: acknowledged, or refused.
        for (id, operation) in self.filesystem.poll_watch_results() {
            if let Some(attachment) = &self.attachment {
                let frame = WireEnvelope::new(attachment.identity.clone(), id, operation);
                self.enqueue(frame);
            }
        }
        // Per-directory and Git notifications of the `WatchDir` subscriptions.
        // A full output queue drops one; the client's periodic refresh is the
        // backstop for any notification that does not arrive.
        for (id, operation) in self.filesystem.poll_changes() {
            if let Some(attachment) = &self.attachment {
                let frame = WireEnvelope::new(attachment.identity.clone(), id, operation);
                self.enqueue(frame);
            }
        }
        if let Some(integration) = &mut self.integration {
            let events = integration.poll();
            if let Some(attachment) = &self.attachment {
                let identity = attachment.identity.clone();
                let request = attachment.request;
                for (id, operation) in events {
                    let frame =
                        WireEnvelope::new(identity.clone(), id.unwrap_or(request), operation);
                    self.enqueue(frame);
                }
            }
        }
        more
    }

    fn poll_codex(&mut self, now: Instant) {
        let setup = self
            .codex_setup
            .as_ref()
            .and_then(|receiver| match receiver.try_recv() {
                Ok(setup) => Some(setup),
                Err(TryRecvError::Disconnected) => Some(CodexSetup::Unavailable),
                Err(TryRecvError::Empty) => None,
            });
        if setup.is_some() {
            self.codex_setup = None;
        }
        let setup = setup.unwrap_or(self.codex_snapshot.setup);
        let reports = self.session.vt.core.take_resume_reports();
        let ended = self.session.has_ended();
        let session = self.codex.as_mut().and_then(|tracker| {
            if ended {
                tracker.set_root(None);
            }
            tracker.observe_resume(reports);
            tracker.poll(now);
            let session = tracker.session()?;
            Some(CodexSessionInfo {
                hooks_observed: session.hooks_observed,
                cwd: RemotePath::new(session.cwd.to_str()?.as_bytes()).ok()?,
                title: session.title.clone(),
                working: session.working,
            })
        });
        let session_id = self.codex.as_ref().and_then(|tracker| {
            let id = tracker.displayed_session_id()?;
            Some(id.to_owned())
        });
        if setup != self.codex_snapshot.setup
            || session != self.codex_snapshot.session
            || session_id != self.codex_snapshot.session_id
        {
            self.codex_snapshot = CodexSessionSnapshot {
                revision: self.codex_snapshot.revision.saturating_add(1),
                setup,
                session,
                session_id,
            };
        }
        let Some(attachment) = self
            .attachment
            .as_ref()
            .filter(|attachment| attachment.snapshot_closed && self.codex_subscribed)
        else {
            return;
        };
        let sent = if let Some(request) = self.codex_state_pending.take() {
            let reply = Operation::CodexSnapshot {
                snapshot: self.codex_snapshot.clone(),
            };
            let sent = self.reply(&request, reply);
            if !sent && self.attachment.is_some() {
                self.codex_state_pending = Some(request);
            }
            sent
        } else if self.codex_sent_revision != self.codex_snapshot.revision {
            let event = Operation::CodexEvent {
                snapshot: self.codex_snapshot.clone(),
            };
            self.enqueue(WireEnvelope::new(
                attachment.identity.clone(),
                attachment.request,
                event,
            ))
        } else {
            false
        };
        if sent {
            self.codex_sent_revision = self.codex_snapshot.revision;
        }
    }

    /// What the tab's agent does, or its shell, with the agent and its
    /// conversation. No agent is there in a shell that runs none.
    fn standing(&self) -> (Standing, Option<SessionProgram>, Option<String>) {
        let own = SessionProgram::of(self.target).filter(|_| !self.shell_target);
        if self.session.is_empty() {
            let chat = self.chat.as_ref();
            let standing = chat.and_then(|chat| chat.standing());
            let id = chat.and_then(|chat| chat.conversation());
            return (standing.unwrap_or(Standing::Rests), own, id);
        }
        if !self.session.is_running() {
            return (Standing::Rests, own, None);
        }
        let known = |found: Option<(Standing, String)>, program| {
            found.map(|(standing, id)| (standing, Some(program), Some(id)))
        };
        let codex = || {
            let tracker = self.codex.as_ref()?;
            let id = tracker.displayed_session_id()?;
            let works = tracker.session().is_some_and(|session| session.working);
            let standing = [Standing::Rests, Standing::Works][usize::from(works)];
            Some((standing, id.to_owned()))
        };
        let opencode = || {
            let (standing, id) = self.integration.as_ref()?.standing()?;
            Some((standing, Some(SessionProgram::OpenCode), id))
        };
        known(self.claude.standing(), SessionProgram::Claude)
            .or_else(|| known(self.grok.standing(), SessionProgram::Grok))
            .or_else(|| known(self.antigravity.standing(), SessionProgram::Antigravity))
            .or_else(|| known(codex(), SessionProgram::Codex))
            .or_else(opencode)
            .unwrap_or_else(|| {
                let works = self.shell_target && self.session.runs_command();
                let standing = [Standing::Rests, Standing::Works][usize::from(works)];
                (standing, own, None)
            })
    }

    /// Follow what the session does: while it works it needs no Made, and the
    /// time without one counts from the end of the work.
    fn step_keep(&mut self, now: Instant) {
        let (standing, program, conversation) = self.standing();
        let works = standing == Standing::Works;
        if works || self.keep.worked {
            self.lease.renew(now);
        }
        self.keep.worked = works;
        self.keep.rests = (standing == Standing::Rests && program.is_some())
            .then(|| self.keep.rests.unwrap_or(now));
        if standing != self.keep.standing {
            self.keep.standing = standing;
            let written = self.keep.written.as_ref().map(|it| &it.session);
            self.keep.since_ms = match written {
                // It changed back before that was written.
                Some(written) if written.standing == standing => written.since_ms,
                _ => crate::kept::now_ms(),
            };
        }
        let silent = now.saturating_duration_since(self.keep.heard) >= SILENT;
        let folder = self.shell_cwd.clone().filter(|_| self.shell_target);
        let record = Record {
            session: KeptSession {
                tab: self.identity.tab.clone(),
                epoch: self.identity.epoch,
                version: env!("CARGO_PKG_VERSION").to_owned(),
                target: if self.shell_target {
                    LaunchTarget::Shell
                } else {
                    self.target
                },
                program,
                conversation,
                chat: (self.session.is_empty() && self.chat.is_some())
                    .then_some(chat_link::VERSION),
                folder: folder.unwrap_or_else(|| self.folder.clone()),
                standing,
                since_ms: self.keep.since_ms,
            },
            listener: self.keep.listener,
            owner: self.identity.authority,
            held: self.attachment.is_some() && !silent,
            left: self.keep.left,
        };
        if self.keep.written.as_ref() == Some(&record) {
            self.keep.outdated = None;
            self.keep.failed_at = None;
            return;
        }
        let since = *self.keep.outdated.get_or_insert(now);
        // No Made may find a session that another one has.
        let urgent = self.keep.written.as_ref().is_none_or(|written| {
            (written.held, written.left, written.session.epoch)
                != (record.held, record.left, record.session.epoch)
        });
        let waited = |since, limit| now.saturating_duration_since(since) >= limit;
        let due = match self.keep.failed_at {
            Some(failed) => waited(failed, WRITE_AGAIN),
            None => urgent || waited(since, RECORD_AFTER),
        };
        if due {
            self.keep.failed_at = record.write(&self.runtime).is_err().then_some(now);
            if self.keep.failed_at.is_none() {
                self.keep.written = Some(record);
                self.keep.outdated = None;
            }
        }
    }

    /// Made leaves. Whether the session goes on without it.
    fn leave(&mut self) -> bool {
        self.keep.left = self.standing().0 != Standing::Rests;
        if self.keep.left {
            self.discards.stop_deletion();
            self.lease.renew(Instant::now());
            // Another Made may look for it as soon as this one has its answer.
            self.step_keep(Instant::now());
        }
        self.keep.left
    }

    /// When the loop has to look again although nothing rang: the end of the
    /// lease, the redraw nudge's next step, discards and replaced watched
    /// directories that come due, a shell folder that settles, the trackers' file reads while their
    /// feature is active, an exit that is still settling, and a write a
    /// closed tab waits for. `None`: only a ring wakes it.
    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        // Claude Code's spool and Grok's hook log are plain files that nothing
        // announces: file watches ring the loop when they change. Only while a
        // Claude Code session is live in the tab, or before a watch is
        // established, are they read on a timer. The Grok inventory, while
        // Grok is on the server, is read when its watch rings, and every
        // second only while this tab has a Grok session (whose process can
        // end without the inventory changing) or its watch is not live.
        let inventory = self
            .grok_detected
            .then(|| self.grok.next_inventory_wake(now))
            .flatten();
        let trackers = [
            self.claude.next_wake(now),
            self.codex
                .as_ref()
                .and_then(|tracker| tracker.next_wake(now)),
            self.grok.next_hook_wake(now),
            inventory,
        ]
        .into_iter()
        .flatten()
        .min();
        // The child ended and its exit is not reported yet: it is reported
        // once its last output is in, which nothing rings for.
        let settling = (self.attachment.is_some()
            && !self.exit_reported
            && !self.session.is_empty()
            && self.session.has_ended())
        .then(|| now + EXIT_SETTLE_POLL);
        // Also when the write ended since the loop looked: nothing rings then,
        // and the next pass ends the supervisor.
        let draining = self.closed.then(|| now + DRAIN_POLL);
        [
            self.lease.deadline(),
            self.keep.next_look(now, self.attachment.is_some()),
            self.redraw.as_ref().map(|nudge| nudge.due),
            self.discards.next_expiry(now, DISCARD_REFRESH),
            self.filesystem.next_rearm(),
            self.cwd_sink.settles_at(),
            trackers,
            settling,
            draining,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Pass on what the chat and the browsers have for Made, behind every other
    /// reply.
    fn flush_channels(&mut self) {
        let browser = self.browser.as_ref().and_then(BrowserHost::link);
        while let Some(attachment) = &mut self.attachment {
            let held = &attachment.pending_stream;
            if !held.is_empty()
                || !attachment.snapshot_closed
                || attachment.output.streamed.load(Ordering::Relaxed) >= MAX_STREAMED
            {
                return;
            }
            let frame = attachment.pending_piece.take().or_else(|| {
                let chat = &mut attachment.chat;
                let of_chat = chat.as_mut().and_then(|chat| chat.next_piece());
                let piece = match of_chat {
                    Some(piece) => piece,
                    None => {
                        let (credit, data) = browser.as_ref()?.next_piece()?;
                        Operation::BrowserLink { credit, data }
                    }
                };
                Some(WireEnvelope::new(
                    attachment.identity.clone(),
                    attachment.request,
                    piece,
                ))
            });
            let Some(frame) = frame else {
                return;
            };
            match attachment.output.try_send(frame) {
                Ok(()) => {}
                // Terminal output fills the lane. A piece that is lost would
                // break the channel.
                Err(TrySendError::Full(frame)) => {
                    attachment.pending_piece = Some(frame);
                    return;
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.detach_frontend();
                    return;
                }
            }
        }
    }

    fn flush_attachment(&mut self) {
        self.flush_stream();
        self.flush_channels();
        let Some(attachment) = self.attachment.as_mut() else {
            return;
        };
        if !attachment.pending_control.is_empty() {
            let pending = std::mem::take(&mut attachment.pending_control);
            let output = attachment.output.clone();
            let mut blocked = false;
            let mut rest = Vec::new();
            for frame in pending {
                if blocked {
                    rest.push(frame);
                    continue;
                }
                match output.try_send(frame) {
                    Ok(()) => {}
                    Err(TrySendError::Full(frame)) => {
                        rest.push(frame);
                        blocked = true;
                    }
                    Err(TrySendError::Disconnected(_)) => {
                        self.detach_frontend();
                        return;
                    }
                }
            }
            if let Some(attachment) = self.attachment.as_mut() {
                attachment.pending_control = rest;
            }
        }
        self.flush_snapshot();
    }

    fn flush_snapshot(&mut self) {
        let Some(attachment) = self.attachment.as_mut() else {
            return;
        };
        while !attachment.snapshot_closed {
            let Some((operation, consumed, closed)) =
                next_snapshot_frame(&attachment.snapshot_rest, false)
            else {
                return;
            };
            let frame =
                WireEnvelope::new(attachment.identity.clone(), attachment.request, operation);
            match attachment.output.try_send(frame) {
                Ok(()) => {
                    if consumed > 0 {
                        attachment.snapshot_rest.drain(..consumed);
                    }
                    if closed {
                        attachment.snapshot_closed = true;
                    }
                }
                Err(TrySendError::Full(_)) => return,
                Err(TrySendError::Disconnected(_)) => {
                    self.detach_frontend();
                    return;
                }
            }
        }
    }

    /// Relay what the PTY queued. True when it stopped at its bound per pass
    /// with more possibly queued.
    fn observe_pty(&mut self) -> bool {
        const MAX_PTY_EVENTS_PER_TICK: usize = 256;
        const MAX_PTY_BYTES_PER_TICK: usize = 256 * 1024;
        let snapshot_pending = self
            .attachment
            .as_ref()
            .is_some_and(|attachment| !attachment.snapshot_closed);
        if snapshot_pending {
            return false;
        }
        // A single event per main-loop tick puts every later keystroke echo
        // behind the shell's startup output and command output. Drain the
        // reader queue in one pass; the bounded output queue is the
        // backpressure point.
        let mut taken = 0;
        for _ in 0..MAX_PTY_EVENTS_PER_TICK {
            // Requests are answered between two passes.
            if taken >= MAX_PTY_BYTES_PER_TICK {
                break;
            }
            if let Some(bytes) = self
                .attachment
                .as_mut()
                .and_then(|attachment| attachment.pending_relay.take())
            {
                if !self.relay_terminal(bytes.clone()) {
                    if let Some(attachment) = self.attachment.as_mut() {
                        attachment.pending_relay = Some(bytes);
                    }
                    return false;
                }
            }
            // The replaced child's last output and the mode reset go first.
            if let Some(bytes) = self.relay_tail.pop_front() {
                if self.attachment.is_some() && !self.relay_terminal(bytes.clone()) {
                    self.relay_tail.push_front(bytes);
                    return false;
                }
                continue;
            }
            let Some(event) = self.session.poll() else {
                return false;
            };
            match event {
                PtyEvent::Data(mut bytes) => {
                    // What is there already goes in one frame. An exit found
                    // here is not lost: every later poll reports it.
                    while bytes.len() + made_terminal::pty::READ_CHUNK_MAX <= MAX_CHUNK_BYTES {
                        let Some(PtyEvent::Data(more)) = self.session.poll() else {
                            break;
                        };
                        bytes.extend(more);
                    }
                    taken += bytes.len();
                    self.session.observe(&bytes);
                    if self.attachment.is_some() && !self.relay_terminal(bytes.clone()) {
                        if let Some(attachment) = self.attachment.as_mut() {
                            attachment.pending_relay = Some(bytes);
                        }
                        return false;
                    }
                }
                PtyEvent::Exited(status) => {
                    // A reaped child reports its exit status on every poll;
                    // the client learns of it once per attachment.
                    if !self.exit_reported {
                        if let Some(attachment) = &self.attachment {
                            let frame = WireEnvelope::new(
                                attachment.identity.clone(),
                                attachment.request,
                                Operation::TerminalExit { code: status.code },
                            );
                            self.exit_reported = self.enqueue(frame);
                        }
                    }
                    return false;
                }
                // Reported on every poll once the queue is empty, like an
                // exit: nothing more is queued behind it.
                PtyEvent::MonitorError(_) => return false,
                _ => {}
            }
        }
        true
    }

    fn relay_terminal(&mut self, bytes: Vec<u8>) -> bool {
        let Some(attachment) = self.attachment.as_ref() else {
            return true;
        };
        let Some(operation) = live_terminal_output(&bytes) else {
            return true;
        };
        let frame = WireEnvelope::new(attachment.identity.clone(), attachment.request, operation);
        match attachment.output.try_send(frame) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => false,
            Err(TrySendError::Disconnected(_)) => {
                self.detach_frontend();
                true
            }
        }
    }
}

/// What the attachment writer waits on and tells, besides its two lanes.
pub struct WriterSignals {
    /// Rung after a frame is queued on either lane, and once both lanes have
    /// closed.
    pub queued: Arc<Bell>,
    /// Called each time the writer has written everything queued, before it
    /// waits: the loop can then queue what a full lane held back.
    pub drained: Option<Wake>,
    /// Counts the writer's passes, for tests.
    pub passes: Option<Arc<AtomicU64>>,
}

/// Writes queued frames to the attachment's socket until it ends. A frame the
/// wire refuses is dropped on its own; only the socket failing ends the
/// attachment. Control frames go first. With nothing queued the writer waits
/// for `signals.queued`.
pub fn writer_loop(
    mut writer: TcpStream,
    control_rx: Receiver<WireEnvelope>,
    data_rx: Receiver<WireEnvelope>,
    streamed: &AtomicUsize,
    terminal: &AtomicUsize,
    signals: &WriterSignals,
) {
    loop {
        if let Some(passes) = &signals.passes {
            passes.fetch_add(1, Ordering::Relaxed);
        }
        let frame = match control_rx.try_recv() {
            Ok(frame) => frame,
            Err(control) => match data_rx.try_recv() {
                Ok(frame) => frame,
                // Both senders are gone: nothing more can come.
                Err(TryRecvError::Disconnected) if control == TryRecvError::Disconnected => break,
                // Nothing queued, or one lane closed while the other is
                // still being dropped: its close rings the bell too.
                Err(_) => {
                    if let Some(drained) = &signals.drained {
                        drained();
                    }
                    signals.queued.wait(None);
                    continue;
                }
            },
        };
        let bytes = encode(&frame);
        // Written or dropped, it no longer holds a place of the streamed ones.
        let streams = is_streamed(&frame.operation);
        let output = match &frame.operation {
            Operation::TerminalOutput { data, .. } => data.as_bytes().len(),
            _ => 0,
        };
        if let Ok(bytes) = bytes {
            if write_bytes_retry(&mut writer, &bytes).is_err() {
                break;
            }
        }
        if streams {
            streamed.fetch_sub(1, Ordering::Relaxed);
        }
        terminal.fetch_sub(output, Ordering::Relaxed);
    }
}

fn write_bytes_retry(writer: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    let mut offset = 0;
    while offset < bytes.len() {
        match writer.write(&bytes[offset..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "attachment closed",
                ));
            }
            Ok(n) => offset += n,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) =>
            {
                // Backpressure is not attachment death. A broken pipe still returns.
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    }
    writer.flush()
}

fn current_target() -> Result<RemoteTarget, ErrorCode> {
    match made_platform::remote_target().map_err(io_error)?.as_str() {
        "x86_64-unknown-linux-gnu" => Ok(RemoteTarget::LinuxX64),
        "aarch64-unknown-linux-gnu" => Ok(RemoteTarget::LinuxArm64),
        "aarch64-apple-darwin" => Ok(RemoteTarget::MacosArm64),
        _ => Err(ErrorCode::Unsupported),
    }
}

fn chunk_git(command: crate::protocol::GitRead, bytes: &[u8]) -> Vec<Operation> {
    let mut results = Vec::new();
    for (index, chunk) in bytes.chunks(MAX_CHUNK_BYTES).enumerate() {
        let Ok(data) = Chunk::new(chunk.to_vec()) else {
            break;
        };
        results.push(Operation::GitResult {
            command,
            offset: (index * MAX_CHUNK_BYTES) as u64,
            data,
            done: (index + 1) * MAX_CHUNK_BYTES >= bytes.len(),
        });
    }
    if results.is_empty() {
        if let Ok(data) = Chunk::new(Vec::new()) {
            results.push(Operation::GitResult {
                command,
                offset: 0,
                data,
                done: true,
            });
        }
    }
    results
}

pub fn read_envelope(reader: &mut impl Read) -> io::Result<WireEnvelope> {
    let mut prefix = [0; 4];
    reader.read_exact(&mut prefix)?;
    let n = u32::from_be_bytes(prefix) as usize;
    if n == 0 || n > MAX_FRAME_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame limit"));
    }
    let mut payload = vec![0; n];
    reader.read_exact(&mut payload)?;
    let frame: WireEnvelope = serde_json::from_slice(&payload)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid frame"))?;
    frame
        .validate()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid frame"))?;
    Ok(frame)
}

pub fn write_envelope(writer: &mut impl Write, frame: &WireEnvelope) -> io::Result<()> {
    writer.write_all(
        &encode(frame).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid frame"))?,
    )?;
    writer.flush()
}

#[cfg(test)]
mod url_request_tests {
    use super::*;
    use made_platform::open_url::validate_url;

    #[test]
    fn a_failed_delivery_is_not_acknowledged_on_retry() {
        let mut gate = UrlRateGate::new(URL_REQUEST_WINDOW);
        let url = validate_url("https://example.com/login").unwrap();
        let start = Instant::now();
        // The output queue was full: refused, and nothing recorded.
        assert!(!url_request_acked(&mut gate, &url, start, || false));
        // The retry inside the window must be delivered, not coalesced.
        let mut delivered = false;
        let retry = start + Duration::from_millis(200);
        assert!(url_request_acked(&mut gate, &url, retry, || {
            delivered = true;
            true
        }));
        assert!(
            delivered,
            "the retry was delivered, not acked as a duplicate"
        );
        // A real repeat of a delivered request is coalesced without delivery.
        assert!(url_request_acked(
            &mut gate,
            &url,
            retry + Duration::from_millis(100),
            || panic!("a duplicate is not delivered again")
        ));
        let other = validate_url("https://other.example/").unwrap();
        assert!(!url_request_acked(
            &mut gate,
            &other,
            retry + Duration::from_millis(100),
            || panic!("a limited request is not delivered")
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A streamed frame counts while it is in the lane or being written, and
    /// not when the lane had no room for it.
    #[test]
    fn a_streamed_frame_the_lane_has_no_room_for_is_not_counted() {
        let (control, _control_rx) = mpsc::sync_channel(1);
        let (data, data_rx) = mpsc::sync_channel(1);
        let queued = Arc::new(Bell::default());
        let output = OutputQueue {
            control,
            data,
            streamed: Arc::default(),
            terminal: Arc::default(),
            queued: Arc::clone(&queued),
            _closed: Arc::new(RingOnDrop(queued)),
        };
        let identity = Identity {
            authority: AuthorityId([1; 16]),
            tab: TabCapability::random().unwrap(),
            epoch: 1,
            generation: 1,
        };
        let frame = |operation| WireEnvelope::new(identity.clone(), 1, operation);
        let streamed = || {
            frame(Operation::DiffResult {
                state: DiffState::Text,
                offset: 0,
                data: Chunk::new(Vec::new()).unwrap(),
                done: true,
            })
        };
        let terminal = || frame(live_terminal_output(b"x").unwrap());
        let count = || output.streamed.load(Ordering::Relaxed);
        output.try_send(terminal()).unwrap();
        for _ in 0..3 {
            assert!(output.try_send(streamed()).is_err());
            assert_eq!(count(), 0);
        }
        data_rx.recv().unwrap();
        output.try_send(streamed()).unwrap();
        assert_eq!(count(), 1);
        assert!(output.try_send(streamed()).is_err());
        assert_eq!(count(), 1);
        data_rx.recv().unwrap();
        output.try_send(terminal()).unwrap();
        assert_eq!(count(), 1, "until it is written");
        drop(data_rx);
        assert!(output.try_send(streamed()).is_err());
        assert_eq!(count(), 1);
    }
}
