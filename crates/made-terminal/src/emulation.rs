//! VT parsing and screen state behind the `TerminalCore` boundary.
//!
//! # Implementation choice (design D6 fallback)
//!
//! The change design names `libghostty-vt` as the preferred terminal core and
//! explicitly permits a fallback behind this boundary. This environment has no
//! Zig toolchain, so `libghostty-vt` cannot be built. The current implementation
//! therefore wraps [`alacritty_terminal`] 0.26, which provides the required VT
//! parser, alternate screen, bounded scrollback, Unicode width handling, title
//! events, and selection extraction.
//!
//! The boundary is deliberately narrow and uses only Made-owned types in its
//! public surface: bytes in; owned snapshots, cursor, title, cwd, damage, and
//! selection text out. Swapping in `libghostty-vt` later means replacing the
//! private `Term` field and the mapping functions below, not changing callers.
//!
//! OSC 7 (shell cwd) is not handled by `alacritty_terminal`'s event API, so a
//! small incremental OSC scanner runs alongside the VT parser. It only observes
//! the byte stream and never alters what the emulator sees.
//!
//! Known fallback limits: width handling is per Unicode code point, so
//! multi-code-point ZWJ emoji sequences are not clustered into one grapheme.
//! Single emoji and CJK width are correct; the renderer must trust cell widths.
//!
//! The crate stays OS-agnostic: no `cfg(target_os)` and no direct OS APIs.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions as VtDimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell as VtCell, Flags as VtFlags};
use alacritty_terminal::term::{
    ClipboardType, Config as VtConfig, Osc52, RenderableCursor, Term, TermDamage, TermMode,
};
use alacritty_terminal::vte::ansi::{
    Color as VtColor, CursorShape as VtCursorShape, NamedColor, Processor, Rgb,
};

use made_platform::{shell_integration::CWD_SETTLE, Clipboard, PlatformError};

use crate::resume::{ResumeReport, ResumeReports, ResumeToken};

/// Maximum number of bytes retained for one OSC sequence by the cwd scanner.
const OSC_BUFFER_LIMIT: usize = 8 * 1024;
/// Largest accepted OSC 7501 sequence body, including the `7501;` prefix.
const PROTOCOL_SEQUENCE_LIMIT: usize = 4096;
/// Most protocol events kept between [`TerminalCore::take_protocol_events`] calls.
const PROTOCOL_EVENT_LIMIT: usize = 256;
/// The Program Status Protocol capability reply.
const PROTOCOL_PROBE_REPLY: &[u8] = b"\x1b]7501;?\x07";
/// A probe is answered at most once per this window, so a tty that echoes the
/// reply (which equals the probe) cannot start an endless exchange.
const PROTOCOL_PROBE_WINDOW: Duration = Duration::from_secs(1);
/// Known `app` values accepted by the OSC 7501 parser.
const PROTOCOL_APP_CLAUDE: &[u8] = b"claude-code";
const PROTOCOL_APP_ANTIGRAVITY: &[u8] = b"antigravity";
/// Maximum Unicode scalar values retained from an OSC 7501 `title` field.
const PROTOCOL_TITLE_MAX_CHARS: usize = 120;

/// Terminal viewport size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub rows: usize,
    pub cols: usize,
}

impl Default for TerminalSize {
    fn default() -> Self {
        Self { rows: 24, cols: 80 }
    }
}

/// A color independent of the emulator implementation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalColor {
    /// The terminal's default foreground or background.
    #[default]
    Default,
    /// Index into the 256-color palette.
    Indexed(u8),
    /// 24-bit truecolor.
    Rgb(u8, u8, u8),
}

/// Cell attribute flags used by the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellAttributes {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub hidden: bool,
    pub strikethrough: bool,
}

/// One rendered cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellSnapshot {
    pub ch: char,
    /// Combining characters attached to `ch` (zero-width code points).
    pub combining: Vec<char>,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub attributes: CellAttributes,
    /// This cell is the leading cell of a double-width character.
    pub wide: bool,
    /// This cell is the trailing spacer of a double-width character.
    pub wide_spacer: bool,
    /// This cell is the last cell of a soft-wrapped line.
    pub wrapped: bool,
}

impl Default for CellSnapshot {
    fn default() -> Self {
        Self {
            ch: ' ',
            combining: Vec::new(),
            fg: TerminalColor::Default,
            bg: TerminalColor::Default,
            attributes: CellAttributes::default(),
            wide: false,
            wide_spacer: false,
            wrapped: false,
        }
    }
}

impl CellSnapshot {
    /// Text contributed by this cell, excluding trailing wide spacers.
    pub fn text(&self) -> String {
        if self.wide_spacer {
            return String::new();
        }
        let mut text = String::new();
        text.push(self.ch);
        text.extend(self.combining.iter());
        text
    }
}

/// Cursor shape exposed to the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
    HollowBlock,
    Hidden,
}

/// Cursor state in viewport coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorSnapshot {
    /// Visible row, clamped to the viewport.
    pub row: usize,
    /// Visible column.
    pub col: usize,
    pub shape: CursorShape,
    /// Whether the cursor is inside the viewport and visible.
    pub visible: bool,
    pub blinking: bool,
}

impl Default for CursorSnapshot {
    fn default() -> Self {
        Self {
            row: 0,
            col: 0,
            shape: CursorShape::Block,
            visible: true,
            blinking: false,
        }
    }
}

/// One row of terminal cells.
///
/// Debug output reports counts rather than cell text; screen and scrollback
/// content can be arbitrarily large and may contain user secrets.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct LineSnapshot {
    pub cells: Vec<CellSnapshot>,
    /// Plain text with wide spacers skipped and trailing blanks trimmed.
    pub text: String,
    /// Whether the row continues on the next row (soft wrap).
    pub wrapped: bool,
}

impl fmt::Debug for LineSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LineSnapshot")
            .field("cell_count", &self.cells.len())
            .field("text_len", &self.text.len())
            .field("wrapped", &self.wrapped)
            .finish()
    }
}

/// Owned render snapshot of the visible viewport.
///
/// Debug output deliberately omits cell text and title contents. Terminal
/// output is untrusted and can be large; callers that need content use
/// [`Self::text`], [`Self::row_text`], or the cell accessors.
#[derive(Clone, PartialEq, Eq)]
pub struct TerminalSnapshot {
    pub size: TerminalSize,
    /// Row-major cells, `size.rows * size.cols` entries.
    pub cells: Vec<CellSnapshot>,
    pub cursor: CursorSnapshot,
    pub alternate_screen: bool,
    pub title: Option<String>,
    pub cwd: Option<PathBuf>,
    pub display_offset: usize,
    pub version: u64,
    /// A content id per viewport row, `size.rows` entries. Only
    /// [`TerminalCore::update_snapshot`] assigns them: a row that moved keeps
    /// the id of the row it came from, and a row whose content changed gets a
    /// new one. Two rows with the same content may share an id. Ids are
    /// nonzero; [`TerminalCore::snapshot`] fills the field with zeros, and a
    /// zero id never identifies content.
    pub row_ids: Vec<u64>,
    /// The hash of the raw terminal row each row was taken from, used by
    /// [`TerminalCore::update_snapshot`] to find moved rows. Keyed per core:
    /// meaningless to anything else, and zeros in [`TerminalCore::snapshot`].
    pub row_hashes: Vec<u64>,
}

impl Default for TerminalSnapshot {
    /// An empty snapshot with no rows, which [`TerminalCore::update_snapshot`]
    /// fills in full.
    fn default() -> Self {
        Self {
            size: TerminalSize { rows: 0, cols: 0 },
            cells: Vec::new(),
            cursor: CursorSnapshot::default(),
            alternate_screen: false,
            title: None,
            cwd: None,
            display_offset: 0,
            version: 0,
            row_ids: Vec::new(),
            row_hashes: Vec::new(),
        }
    }
}

impl fmt::Debug for TerminalSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TerminalSnapshot")
            .field("size", &self.size)
            .field("cell_count", &self.cells.len())
            .field("cursor", &self.cursor)
            .field("alternate_screen", &self.alternate_screen)
            .field("title_len", &self.title.as_ref().map(String::len))
            .field("cwd", &self.cwd)
            .field("display_offset", &self.display_offset)
            .field("version", &self.version)
            .finish()
    }
}

impl TerminalSnapshot {
    /// Cell at a viewport position.
    pub fn cell(&self, row: usize, col: usize) -> Option<&CellSnapshot> {
        if row >= self.size.rows || col >= self.size.cols {
            return None;
        }
        self.cells.get(row * self.size.cols + col)
    }

    /// Text of one viewport row.
    pub fn row_text(&self, row: usize) -> String {
        if row >= self.size.rows {
            return String::new();
        }
        let start = row * self.size.cols;
        line_text(&self.cells[start..start + self.size.cols])
    }

    /// Visible text, rows joined by newlines with trailing empty rows removed.
    pub fn text(&self) -> String {
        let mut rows: Vec<String> = (0..self.size.rows).map(|row| self.row_text(row)).collect();
        while rows.last().is_some_and(|row| row.is_empty()) {
            rows.pop();
        }
        rows.join("\n")
    }
}

/// Damaged viewport lines since the previous [`TerminalCore::take_damage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageLine {
    pub row: usize,
    pub left: usize,
    pub right: usize,
}

/// Accumulated damage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalDamage {
    /// Render every cell.
    pub full: bool,
    pub lines: Vec<DamageLine>,
}

impl TerminalDamage {
    pub fn is_empty(&self) -> bool {
        !self.full && self.lines.is_empty()
    }
}

/// Program Status Protocol state carried by a session-level emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

/// Program that emitted a session-level OSC 7501 event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolApp {
    /// `app=claude-code`.
    ClaudeCode,
    /// `app=antigravity`.
    Antigravity,
}

/// Event produced by a Program Status Protocol (OSC 7501) sequence, or by the
/// shell prompt that ends what they told, in the order they came.
///
/// `msg` and `kind` are never retained. `title` is decoded only for
/// [`ProtocolApp::Antigravity`], sanitized, and bounded to 120 Unicode scalar
/// values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolEvent {
    /// The capability probe was received (and already answered).
    Probe,
    /// A session-level status emission.
    Status {
        app: ProtocolApp,
        state: ProtocolState,
        title: Option<String>,
    },
    /// A session-level `state=clear`; `app` is `None` when the emission carried
    /// no `app` field (bare clear).
    Clear { app: Option<ProtocolApp> },
    /// The shell reported its folder (OSC 7), as it does at its prompt.
    Prompt,
}

/// What [`TerminalCore::update_snapshot`] does with one viewport row.
#[derive(Clone, Copy)]
enum RowPlan {
    /// The row is as it was.
    Keep,
    /// The row has the content of this old row.
    Move(usize),
    /// The row is converted from the terminal's cells.
    Convert,
}

/// VT terminal state behind the replaceable `TerminalCore` boundary.
pub struct TerminalCore {
    term: Term<CoreListener>,
    parser: Processor,
    listener: Arc<Mutex<ListenerState>>,
    size: TerminalSize,
    scrollback_limit: usize,
    version: u64,
    damage: TerminalDamage,
    osc: OscScanner,
    cwd: Option<PathBuf>,
    cwd_reports: u64,
    /// The folder changed to while a command runs, and when it counts.
    cwd_moving: Option<(PathBuf, Instant)>,
    protocol_events: Vec<ProtocolEvent>,
    last_probe_reply: Option<Instant>,
    /// Keys the raw-row hashes of [`Self::update_snapshot`]; random per core
    /// so terminal output cannot craft collisions.
    row_hasher: RandomState,
    /// The last row id handed out; ids start at 1.
    last_row_id: u64,
    converted_rows: u64,
    /// The previous cell buffer of a full-damage update, reused.
    spare_cells: Vec<CellSnapshot>,
    /// The bytes of the row being hashed, reused.
    hash_bytes: Vec<u8>,
}

impl TerminalCore {
    /// Create a terminal with a bounded scrollback and the default 24x80 size.
    pub fn new() -> Self {
        Self::with_size(TerminalSize::default(), 10_000)
    }

    /// Create a terminal of `size` with `scrollback_lines` of history.
    pub fn with_size(size: TerminalSize, scrollback_lines: usize) -> Self {
        let size = normalize_size(size);
        let config = VtConfig {
            scrolling_history: scrollback_lines,
            // OSC 52 may write the clipboard; queries that would read it
            // back to the child are refused.
            osc52: Osc52::OnlyCopy,
            ..VtConfig::default()
        };
        let listener_state = Arc::new(Mutex::new(ListenerState::default()));
        let listener = CoreListener {
            state: listener_state.clone(),
        };
        let dimensions = VtSize { size };
        let term = Term::new(config, &dimensions, listener);
        let mut core = Self {
            term,
            parser: Processor::new(),
            listener: listener_state,
            size,
            scrollback_limit: scrollback_lines,
            version: 0,
            damage: TerminalDamage::default(),
            osc: OscScanner::default(),
            cwd: None,
            cwd_reports: 0,
            cwd_moving: None,
            protocol_events: Vec::new(),
            last_probe_reply: None,
            row_hasher: RandomState::new(),
            last_row_id: 0,
            converted_rows: 0,
            spare_cells: Vec::new(),
            hash_bytes: Vec::new(),
        };
        core.collect_damage();
        core
    }

    /// Feed PTY output bytes.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.feed_at(bytes, Instant::now());
    }

    /// Feed PTY output bytes received at `now`.
    pub fn feed_at(&mut self, bytes: &[u8], now: Instant) {
        if bytes.is_empty() {
            return;
        }
        // The scanner stops right after a capability probe so the probe reply
        // is queued between the parser advances, keeping stream order with any
        // reply (for example DA1) to a query that follows the probe.
        let mut rest = bytes;
        while !rest.is_empty() {
            let consumed = self.osc.advance(rest);
            self.parser.advance(&mut self.term, &rest[..consumed]);
            let mut events = self.osc.take_events();
            if self.osc.take_probe() {
                let due = self.last_probe_reply.is_none_or(|last| {
                    now.saturating_duration_since(last) >= PROTOCOL_PROBE_WINDOW
                });
                if due {
                    self.last_probe_reply = Some(now);
                    self.listener_state_mut()
                        .replies
                        .push(Reply::Bytes(PROTOCOL_PROBE_REPLY.to_vec()));
                } else {
                    // The scanner stops right after the probe, so it is last.
                    events.pop();
                }
            }
            self.protocol_events.extend(events);
            rest = &rest[consumed..];
        }
        // alacritty_terminal 0.26 moves a scrolled-back view up when a region
        // below the top scrolls, though no line entered history; a view past
        // history reads wrapped rows (a debug assertion in debug builds). A
        // zero scroll clamps it.
        let grid = self.term.grid();
        if grid.display_offset() > grid.history_size() {
            self.term.scroll_display(Scroll::Delta(0));
        }
        if let Some(cwd) = self.osc.take_cwd() {
            self.cwd = Some(cwd);
            self.cwd_reports = self.cwd_reports.wrapping_add(1);
            self.cwd_moving = None;
        }
        if let Some(path) = self.osc.moving.take() {
            self.cwd_moving = Some((path, now + CWD_SETTLE));
        }
        let excess = self
            .protocol_events
            .len()
            .saturating_sub(PROTOCOL_EVENT_LIMIT);
        self.protocol_events.drain(..excess);
        self.version = self.version.wrapping_add(1);
        self.collect_damage();
    }

    /// Resize the grid. `rows` and `cols` are clamped to the emulator minimum.
    pub fn resize(&mut self, rows: usize, cols: usize) {
        let size = normalize_size(TerminalSize { rows, cols });
        if size == self.size {
            return;
        }
        self.term.resize(VtSize { size });
        self.size = size;
        self.version = self.version.wrapping_add(1);
        self.damage.full = true;
        self.damage.lines.clear();
        self.term.reset_damage();
    }

    /// Current viewport size.
    pub fn size(&self) -> TerminalSize {
        self.size
    }

    /// Monotonic content version. Bumped by feed, resize, and scroll.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Take accumulated damage. The caller should redraw at least these lines.
    pub fn take_damage(&mut self) -> TerminalDamage {
        std::mem::take(&mut self.damage)
    }

    /// Owned visible viewport snapshot.
    pub fn snapshot(&self) -> TerminalSnapshot {
        let content = self.term.renderable_content();
        let offset = content.display_offset;
        let mut cells = vec![CellSnapshot::default(); self.size.rows * self.size.cols];

        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset as i32;
            if row < 0 || row as usize >= self.size.rows {
                continue;
            }
            let col = indexed.point.column.0;
            if col >= self.size.cols {
                continue;
            }
            let index = row as usize * self.size.cols + col;
            cells[index] = map_cell(indexed.cell);
        }

        TerminalSnapshot {
            size: self.size,
            cells,
            cursor: self.cursor_snapshot(content.cursor, offset),
            alternate_screen: content.mode.contains(TermMode::ALT_SCREEN),
            title: self.title(),
            cwd: self.cwd.clone(),
            display_offset: offset,
            version: self.version,
            row_ids: vec![0; self.size.rows],
            row_hashes: vec![0; self.size.rows],
        }
    }

    /// Bring `kept` up to date with the visible viewport, giving what
    /// [`Self::snapshot`] gives plus the content id of every row.
    ///
    /// Only damaged rows are looked at: with full damage, which is how a
    /// scroll, a scrollback offset change, an alternate screen switch, a
    /// resize and a palette change report, that is every row. The raw row is
    /// hashed, and a row that `kept` already holds, at its own position or at
    /// another, is kept or moved instead of converted. TUIs redraw shifted
    /// content in place with cursor positioning, which alacritty reports as
    /// partial damage on every row, so this holds for partial damage too. A
    /// `kept` that is empty or of another size is converted in full. Pending
    /// damage is read, not taken: the caller keeps calling
    /// [`Self::take_damage`] after each update, and `kept` is only correct if
    /// it is updated before each take.
    pub fn update_snapshot(&mut self, kept: &mut TerminalSnapshot) {
        let rows = self.size.rows;
        let cols = self.size.cols;
        let content = self.term.renderable_content();
        let offset = content.display_offset;
        let cursor = self.cursor_snapshot(content.cursor, offset);
        let alternate_screen = content.mode.contains(TermMode::ALT_SCREEN);

        let usable = kept.size == self.size
            && kept.cells.len() == rows * cols
            && kept.row_ids.len() == rows
            && kept.row_hashes.len() == rows;
        if !usable {
            kept.size = self.size;
            kept.cells.clear();
            kept.row_ids.clear();
            kept.row_hashes.clear();
        }
        let full = !usable || self.damage.full;
        let (plan, hashes) = self.plan_rows(kept, offset, full);
        let moves = plan.iter().any(|row| matches!(row, RowPlan::Move(_)));
        if usable && !moves {
            // Nothing moves, so the rows convert in place.
            for (row, plan) in plan.iter().enumerate() {
                if matches!(plan, RowPlan::Convert) {
                    self.convert_row(kept, row, offset, hashes[row]);
                }
            }
        } else {
            self.rebuild_rows(kept, offset, &plan, hashes);
        }
        if !full {
            // Writing at the start of a row can clear the leading wide
            // character spacer in the last cell of the row above, which
            // alacritty does not report as damage. Catch that cell here.
            for index in 0..self.damage.lines.len() {
                let row = self.damage.lines[index].row;
                if (1..rows).contains(&row) && self.last_cell_changed(kept, row - 1, offset) {
                    let raw = viewport_row(&self.term, row - 1, offset, cols);
                    let hash = hash_raw_row(&self.row_hasher, raw, &mut self.hash_bytes);
                    self.convert_row(kept, row - 1, offset, hash);
                }
            }
        }

        kept.cursor = cursor;
        kept.alternate_screen = alternate_screen;
        kept.title = self.title();
        kept.cwd = self.cwd.clone();
        kept.display_offset = offset;
        kept.version = self.version;
    }

    /// Number of viewport rows [`Self::update_snapshot`] has converted from
    /// terminal cells so far. A row it moved or left alone is not counted.
    pub fn converted_rows(&self) -> u64 {
        self.converted_rows
    }

    fn cursor_snapshot(&self, cursor: RenderableCursor, offset: usize) -> CursorSnapshot {
        let cursor_row = cursor.point.line.0 + offset as i32;
        let visible_row = cursor_row.clamp(0, self.size.rows.saturating_sub(1) as i32) as usize;
        let cursor_col = cursor.point.column.0.min(self.size.cols - 1);
        let shape = map_cursor_shape(cursor);
        CursorSnapshot {
            row: visible_row,
            col: cursor_col,
            shape,
            visible: shape != CursorShape::Hidden
                && cursor_row >= 0
                && (cursor_row as usize) < self.size.rows,
            blinking: self.term.cursor_style().blinking,
        }
    }

    /// Decide what each viewport row of `kept` needs, and hash the raw rows
    /// that were looked at. The hashes returned are `kept`'s, with those of
    /// the damaged rows replaced (every row's, with `all`).
    ///
    /// A damaged row whose hash is its old row's is [`RowPlan::Keep`]. One
    /// whose hash another old row has moves from it, the first of equal old
    /// rows if there are several. Any other is converted.
    fn plan_rows(
        &mut self,
        kept: &TerminalSnapshot,
        offset: usize,
        all: bool,
    ) -> (Vec<RowPlan>, Vec<u64>) {
        let rows = self.size.rows;
        let cols = self.size.cols;
        let mut hashes = kept.row_hashes.clone();
        hashes.resize(rows, 0);
        let mut plan = vec![RowPlan::Keep; rows];
        let mut damaged = vec![all; rows];
        if !all {
            for line in &self.damage.lines {
                if line.row < rows {
                    damaged[line.row] = true;
                }
            }
        }
        // Where each old row sits, by raw-row hash; the first of equal rows.
        let mut sources: Option<HashMap<u64, usize>> = None;
        for row in 0..rows {
            if !damaged[row] {
                continue;
            }
            let raw = viewport_row(&self.term, row, offset, cols);
            let hash = hash_raw_row(&self.row_hasher, raw, &mut self.hash_bytes);
            if kept.row_hashes.get(row) == Some(&hash) {
                continue;
            }
            hashes[row] = hash;
            let sources = sources.get_or_insert_with(|| {
                let mut sources = HashMap::with_capacity(kept.row_hashes.len());
                for (index, &hash) in kept.row_hashes.iter().enumerate() {
                    sources.entry(hash).or_insert(index);
                }
                sources
            });
            plan[row] = match sources.get(&hash) {
                Some(&source) => RowPlan::Move(source),
                None => RowPlan::Convert,
            };
        }
        (plan, hashes)
    }

    /// Rebuild the cells of `kept` as `plan` says, moving the rows it already
    /// holds. `plan` and `hashes` come from [`Self::plan_rows`].
    fn rebuild_rows(
        &mut self,
        kept: &mut TerminalSnapshot,
        offset: usize,
        plan: &[RowPlan],
        hashes: Vec<u64>,
    ) {
        let rows = self.size.rows;
        let cols = self.size.cols;
        let mut old_cells = std::mem::take(&mut kept.cells);
        let old_ids = std::mem::take(&mut kept.row_ids);
        let old_rows = old_ids.len();

        // Decide each row before any old row is moved out, so a converted
        // row can still be compared with the old row at its position.
        let mut moved_from: Vec<Option<usize>> = Vec::with_capacity(rows);
        let mut converted: Vec<CellSnapshot> = Vec::new();
        let mut ids = Vec::with_capacity(rows);
        for (row, plan) in plan.iter().enumerate() {
            match *plan {
                RowPlan::Keep => {
                    moved_from.push(Some(row));
                    ids.push(old_ids[row]);
                }
                RowPlan::Move(source) => {
                    moved_from.push(Some(source));
                    ids.push(old_ids[source]);
                }
                RowPlan::Convert => {
                    let raw = viewport_row(&self.term, row, offset, cols);
                    let start = converted.len();
                    converted.extend(raw.iter().map(map_cell));
                    self.converted_rows += 1;
                    moved_from.push(None);
                    let same_place = old_cells.len() == rows * cols
                        && old_cells[row * cols..(row + 1) * cols] == converted[start..];
                    ids.push(if same_place {
                        old_ids[row]
                    } else {
                        self.last_row_id += 1;
                        self.last_row_id
                    });
                }
            }
        }

        let mut cells = std::mem::take(&mut self.spare_cells);
        cells.clear();
        cells.reserve(rows * cols);
        let mut converted = converted.into_iter();
        // Where each old row went. A row that a second row repeats, such as a
        // blank one, is cloned from the first.
        let mut moved_to: Vec<Option<usize>> = vec![None; old_rows];
        for (row, source) in moved_from.into_iter().enumerate() {
            match source {
                None => cells.extend(converted.by_ref().take(cols)),
                Some(source) => match moved_to[source] {
                    Some(first) => cells.extend_from_within(first * cols..(first + 1) * cols),
                    None => {
                        moved_to[source] = Some(row);
                        cells.extend(
                            old_cells[source * cols..(source + 1) * cols]
                                .iter_mut()
                                .map(std::mem::take),
                        );
                    }
                },
            }
        }

        kept.cells = cells;
        kept.row_ids = ids;
        kept.row_hashes = hashes;
        self.spare_cells = old_cells;
    }

    /// Convert one damaged viewport row of `kept` in place, whose raw hash is
    /// `hash`. A row that comes out equal keeps its id.
    fn convert_row(&mut self, kept: &mut TerminalSnapshot, row: usize, offset: usize, hash: u64) {
        let cols = self.size.cols;
        let raw = viewport_row(&self.term, row, offset, cols);
        kept.row_hashes[row] = hash;
        let mut changed = false;
        for (slot, cell) in kept.cells[row * cols..(row + 1) * cols].iter_mut().zip(raw) {
            let converted = map_cell(cell);
            if *slot != converted {
                *slot = converted;
                changed = true;
            }
        }
        self.converted_rows += 1;
        if changed {
            self.last_row_id += 1;
            kept.row_ids[row] = self.last_row_id;
        }
    }

    /// Whether the last cell of a viewport row differs from `kept`'s.
    fn last_cell_changed(&self, kept: &TerminalSnapshot, row: usize, offset: usize) -> bool {
        let cols = self.size.cols;
        viewport_row(&self.term, row, offset, cols)
            .last()
            .is_some_and(|cell| map_cell(cell) != kept.cells[(row + 1) * cols - 1])
    }

    /// Latest history lines, oldest first, limited to `max_lines` from the end.
    pub fn history(&self, max_lines: usize) -> Vec<LineSnapshot> {
        let history = self.history_len();
        let take = history.min(max_lines);
        let start = history - take;
        (start..history)
            .filter_map(|index| {
                let line = index as i32 - history as i32;
                self.line_at(line)
            })
            .collect()
    }

    /// Number of scrollback lines currently retained (bounded ring).
    pub fn history_len(&self) -> usize {
        self.term.history_size()
    }

    /// Alias for [`TerminalCore::history_len`] used by UI code.
    pub fn scrollback_len(&self) -> usize {
        self.history_len()
    }

    /// The configured scrollback bound.
    pub fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    /// Snapshot of one grid line. Negative indices are history lines.
    pub fn line_at(&self, line: i32) -> Option<LineSnapshot> {
        let history = self.history_len() as i32;
        let bottom = self.size.rows as i32 - 1;
        if line < -history || line > bottom {
            return None;
        }
        let row = &self.term.grid()[Line(line)];
        let cells: Vec<CellSnapshot> = (0..self.size.cols)
            .map(|col| map_cell(&row[Column(col)]))
            .collect();
        let text = line_text(&cells);
        let wrapped = cells.last().is_some_and(|cell| cell.wrapped);
        Some(LineSnapshot {
            cells,
            text,
            wrapped,
        })
    }

    /// The explicit hyperlink (OSC 8) of the cell at a viewport position:
    /// its id, which tells apart two links with the same URI, and its URI.
    /// The URI is untrusted terminal output.
    pub fn hyperlink_at(&self, row: usize, col: usize) -> Option<(String, String)> {
        if row >= self.size.rows || col >= self.size.cols {
            return None;
        }
        let offset = self.term.grid().display_offset();
        let link = viewport_row(&self.term, row, offset, self.size.cols)
            .get(col)?
            .hyperlink()?;
        Some((link.id().to_owned(), link.uri().to_owned()))
    }

    /// Text of one viewport row.
    pub fn row_text(&self, row: usize) -> String {
        let offset = self.term.grid().display_offset() as i32;
        self.line_at(row as i32 - offset)
            .map(|line| line.text)
            .unwrap_or_default()
    }

    /// Visible viewport text.
    pub fn screen_text(&self) -> String {
        self.snapshot().text()
    }

    /// Scroll the viewport through history. Positive delta scrolls up.
    pub fn scroll(&mut self, delta: i32) {
        if delta == 0 {
            return;
        }
        self.term.scroll_display(Scroll::Delta(delta));
        self.version = self.version.wrapping_add(1);
        self.damage.full = true;
        self.damage.lines.clear();
    }

    /// Return the viewport to the live screen.
    pub fn scroll_to_bottom(&mut self) {
        if self.display_offset() == 0 {
            return;
        }
        self.term.scroll_display(Scroll::Bottom);
        self.version = self.version.wrapping_add(1);
        self.damage.full = true;
        self.damage.lines.clear();
    }

    /// Current scrollback display offset.
    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Latest window title set by OSC 0 or OSC 2.
    pub fn title(&self) -> Option<String> {
        self.listener_state().title.clone()
    }

    /// Current shell working directory reported by OSC 7.
    pub fn cwd(&self) -> Option<&Path> {
        self.cwd.as_deref()
    }

    /// How many data chunks carried an OSC 7 report, including reports that
    /// repeat the current directory. A shell prompt hook sends one per prompt.
    pub fn cwd_report_count(&self) -> u64 {
        self.cwd_reports
    }

    /// When a folder the shell changed to while a command runs counts as its
    /// folder: once it has stayed that for [`CWD_SETTLE`].
    pub fn cwd_settles_at(&self) -> Option<Instant> {
        self.cwd_moving.as_ref().map(|(_, due)| *due)
    }

    /// Take the folder whose time of [`Self::cwd_settles_at`] has come. It is
    /// no prompt report and does not count as one.
    pub fn settle_cwd(&mut self, now: Instant) {
        if let Some((path, _)) = self.cwd_moving.take_if(|(_, due)| now >= *due) {
            self.cwd = Some(path);
        }
    }

    /// Whether the alternate screen is active.
    pub fn alternate_screen(&self) -> bool {
        self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    /// Take VT replies (device attributes, mode reports, size reports, color
    /// queries) that must be written back to the PTY.
    ///
    /// `color` is the palette the caller paints. OSC 10/11/12 and OSC 4 are
    /// wrapped with those RGB values; this core has no palette of its own.
    pub fn take_replies(&mut self, color: impl Fn(QueriedColor) -> [u8; 3]) -> Vec<u8> {
        let pieces = std::mem::take(&mut self.listener_state_mut().replies);
        let mut out = Vec::new();
        for piece in pieces {
            match piece {
                Reply::Bytes(bytes) => out.extend_from_slice(&bytes),
                Reply::Color(index, format) => {
                    let [r, g, b] = color(queried_color(index));
                    let reply = format(Rgb { r, g, b });
                    out.extend_from_slice(reply.as_bytes());
                }
            }
        }
        out
    }

    /// Bind the parser to the credential of the terminal process just prepared.
    pub fn set_resume_token(&mut self, token: Option<ResumeToken>) {
        self.osc.resume.reset(token);
    }

    /// Take authenticated Codex resume metadata received since the last call.
    pub fn take_resume_reports(&mut self) -> Vec<ResumeReport> {
        self.osc.resume.take()
    }

    /// Take the Program Status Protocol events received since the last call.
    pub fn take_protocol_events(&mut self) -> Vec<ProtocolEvent> {
        std::mem::take(&mut self.protocol_events)
    }

    /// Take and clear the bell flag.
    pub fn take_bell(&mut self) -> bool {
        std::mem::replace(&mut self.listener_state_mut().bell, false)
    }

    /// Take the latest OSC 52 clipboard store received since the last call.
    ///
    /// Only the clipboard selection (`c`, or an empty selector) up to
    /// [`crate::input::PASTE_BYTE_LIMIT`] bytes of text is kept; a later store
    /// replaces an earlier one.
    pub fn take_clipboard_store(&mut self) -> Option<String> {
        self.listener_state_mut().clipboard_store.take()
    }

    /// Terminal input modes for the encoder.
    pub fn input_modes(&self) -> crate::input::InputModes {
        let mode = *self.term.mode();
        crate::input::InputModes {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            app_keypad: mode.contains(TermMode::APP_KEYPAD),
            mouse_mode: if mode.contains(TermMode::MOUSE_MOTION) {
                crate::input::MouseMode::Motion
            } else if mode.contains(TermMode::MOUSE_DRAG) {
                crate::input::MouseMode::Drag
            } else if mode.contains(TermMode::MOUSE_REPORT_CLICK) {
                crate::input::MouseMode::Click
            } else {
                crate::input::MouseMode::Off
            },
            sgr_mouse: mode.contains(TermMode::SGR_MOUSE),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            focus_reporting: mode.contains(TermMode::FOCUS_IN_OUT),
            csi_u: mode.contains(TermMode::DISAMBIGUATE_ESC_CODES),
        }
    }

    /// Start a simple selection at a viewport position.
    pub fn select_start(&mut self, row: usize, col: usize) {
        let point = self.viewport_point(row, col);
        self.term.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    }

    /// Extend the active selection to a viewport position.
    pub fn select_update(&mut self, row: usize, col: usize) {
        let point = self.viewport_point(row, col);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, Side::Right);
        }
    }

    /// Clear any selection.
    pub fn clear_selection(&mut self) {
        self.term.selection = None;
    }

    /// Whether a selection exists.
    pub fn has_selection(&self) -> bool {
        self.term.selection.is_some()
    }

    /// Selected text, or `None` when nothing is selected.
    pub fn selection_text(&self) -> Option<String> {
        self.term.selection_to_string()
    }

    /// Copy the selection to a clipboard. Returns `false` when nothing is
    /// selected.
    pub fn copy_selection(&self, clipboard: &mut dyn Clipboard) -> Result<bool, PlatformError> {
        let Some(text) = self.selection_text() else {
            return Ok(false);
        };
        clipboard.set_text(&text)?;
        Ok(true)
    }

    fn viewport_point(&self, row: usize, col: usize) -> Point {
        let offset = self.term.grid().display_offset() as i32;
        Point::new(
            Line(row as i32 - offset),
            Column(col.min(self.size.cols - 1)),
        )
    }

    fn collect_damage(&mut self) {
        let mut full = false;
        let mut lines = Vec::new();
        match self.term.damage() {
            TermDamage::Full => full = true,
            TermDamage::Partial(iterator) => {
                for line in iterator {
                    lines.push(DamageLine {
                        row: line.line,
                        left: line.left,
                        right: line.right,
                    });
                }
            }
        }
        self.term.reset_damage();

        if full {
            self.damage.full = true;
            self.damage.lines.clear();
        } else if !self.damage.full {
            for line in lines {
                if let Some(existing) = self
                    .damage
                    .lines
                    .iter_mut()
                    .find(|existing| existing.row == line.row)
                {
                    existing.left = existing.left.min(line.left);
                    existing.right = existing.right.max(line.right);
                } else {
                    self.damage.lines.push(line);
                }
            }
        }
    }

    fn listener_state(&self) -> MutexGuard<'_, ListenerState> {
        self.listener.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn listener_state_mut(&mut self) -> MutexGuard<'_, ListenerState> {
        self.listener.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl Default for TerminalCore {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_size(size: TerminalSize) -> TerminalSize {
    TerminalSize {
        rows: size.rows.max(1),
        cols: size.cols.max(2),
    }
}

fn line_text(cells: &[CellSnapshot]) -> String {
    let mut text = String::new();
    for cell in cells {
        if cell.wide_spacer {
            continue;
        }
        text.push(cell.ch);
        text.extend(cell.combining.iter());
    }
    let trimmed = text.trim_end_matches(' ').len();
    text.truncate(trimmed);
    text
}

fn map_cell(cell: &VtCell) -> CellSnapshot {
    let flags = cell.flags;
    CellSnapshot {
        ch: cell.c,
        combining: cell
            .zerowidth()
            .map(|chars| chars.to_vec())
            .unwrap_or_default(),
        fg: map_color(cell.fg),
        bg: map_color(cell.bg),
        attributes: CellAttributes {
            bold: flags.contains(VtFlags::BOLD),
            dim: flags.contains(VtFlags::DIM),
            italic: flags.contains(VtFlags::ITALIC),
            underline: flags.intersects(VtFlags::ALL_UNDERLINES),
            inverse: flags.contains(VtFlags::INVERSE),
            hidden: flags.contains(VtFlags::HIDDEN),
            strikethrough: flags.contains(VtFlags::STRIKEOUT),
        },
        wide: flags.contains(VtFlags::WIDE_CHAR),
        wide_spacer: flags
            .intersects(VtFlags::WIDE_CHAR_SPACER | VtFlags::LEADING_WIDE_CHAR_SPACER),
        wrapped: flags.contains(VtFlags::WRAPLINE),
    }
}

/// The raw cells of viewport row `row` when the viewport is scrolled back by
/// `offset`, as `display_iter` maps them.
fn viewport_row(term: &Term<CoreListener>, row: usize, offset: usize, cols: usize) -> &[VtCell] {
    let line = Line(row as i32 - offset as i32);
    let cells = &term.grid()[line][..];
    &cells[..cols.min(cells.len())]
}

/// Hash every field of the raw cells that [`map_cell`] reads. Each cell is
/// packed into two words (plus its zero-width characters, announced by a bit
/// of the first), so the hash stays injective over what `map_cell` reads
/// while the keyed hasher is called as little as possible.
fn hash_raw_row(hasher: &RandomState, cells: &[VtCell], bytes: &mut Vec<u8>) -> u64 {
    bytes.clear();
    for cell in cells {
        let zerowidth = cell.zerowidth();
        let first = u64::from(cell.c)
            | u64::from(cell.flags.bits()) << 32
            | u64::from(zerowidth.is_some()) << 48;
        let second = u64::from(color_word(cell.fg)) | u64::from(color_word(cell.bg)) << 32;
        bytes.extend_from_slice(&first.to_ne_bytes());
        bytes.extend_from_slice(&second.to_ne_bytes());
        if let Some(chars) = zerowidth {
            bytes.extend_from_slice(&(chars.len() as u64).to_ne_bytes());
            for &c in chars {
                bytes.extend_from_slice(&u32::from(c).to_ne_bytes());
            }
        }
    }
    let mut hasher = hasher.build_hasher();
    hasher.write(bytes);
    hasher.finish()
}

/// One word per color: a tag in the top byte, the value below it.
fn color_word(color: VtColor) -> u32 {
    match color {
        VtColor::Spec(rgb) => u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b),
        VtColor::Indexed(index) => 1 << 24 | u32::from(index),
        VtColor::Named(named) => 2 << 24 | named as u32,
    }
}

fn map_color(color: VtColor) -> TerminalColor {
    match color {
        VtColor::Spec(rgb) => TerminalColor::Rgb(rgb.r, rgb.g, rgb.b),
        VtColor::Indexed(index) => TerminalColor::Indexed(index),
        VtColor::Named(named) => match named {
            NamedColor::Foreground | NamedColor::Background | NamedColor::Cursor => {
                TerminalColor::Default
            }
            NamedColor::Black => TerminalColor::Indexed(0),
            NamedColor::Red => TerminalColor::Indexed(1),
            NamedColor::Green => TerminalColor::Indexed(2),
            NamedColor::Yellow => TerminalColor::Indexed(3),
            NamedColor::Blue => TerminalColor::Indexed(4),
            NamedColor::Magenta => TerminalColor::Indexed(5),
            NamedColor::Cyan => TerminalColor::Indexed(6),
            NamedColor::White => TerminalColor::Indexed(7),
            NamedColor::BrightBlack => TerminalColor::Indexed(8),
            NamedColor::BrightRed => TerminalColor::Indexed(9),
            NamedColor::BrightGreen => TerminalColor::Indexed(10),
            NamedColor::BrightYellow => TerminalColor::Indexed(11),
            NamedColor::BrightBlue => TerminalColor::Indexed(12),
            NamedColor::BrightMagenta => TerminalColor::Indexed(13),
            NamedColor::BrightCyan => TerminalColor::Indexed(14),
            NamedColor::BrightWhite => TerminalColor::Indexed(15),
            NamedColor::DimBlack => TerminalColor::Indexed(0),
            NamedColor::DimRed => TerminalColor::Indexed(1),
            NamedColor::DimGreen => TerminalColor::Indexed(2),
            NamedColor::DimYellow => TerminalColor::Indexed(3),
            NamedColor::DimBlue => TerminalColor::Indexed(4),
            NamedColor::DimMagenta => TerminalColor::Indexed(5),
            NamedColor::DimCyan => TerminalColor::Indexed(6),
            NamedColor::DimWhite => TerminalColor::Indexed(7),
            NamedColor::BrightForeground => TerminalColor::Default,
            NamedColor::DimForeground => TerminalColor::Default,
        },
    }
}

fn map_cursor_shape(cursor: RenderableCursor) -> CursorShape {
    match cursor.shape {
        VtCursorShape::Block => CursorShape::Block,
        VtCursorShape::Underline => CursorShape::Underline,
        VtCursorShape::Beam => CursorShape::Bar,
        VtCursorShape::HollowBlock => CursorShape::HollowBlock,
        VtCursorShape::Hidden => CursorShape::Hidden,
    }
}

#[derive(Debug, Clone, Copy)]
struct VtSize {
    size: TerminalSize,
}

impl VtDimensions for VtSize {
    fn total_lines(&self) -> usize {
        self.size.rows
    }

    fn screen_lines(&self) -> usize {
        self.size.rows
    }

    fn columns(&self) -> usize {
        self.size.cols
    }
}

/// Which painted color an OSC 10/11/12 or OSC 4 query is asking for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueriedColor {
    /// OSC 10, the default foreground.
    Foreground,
    /// OSC 11, the default background.
    Background,
    /// OSC 12, the cursor color.
    Cursor,
    /// OSC 4, an indexed palette slot. 0–15 are ANSI, 16–255 the cube and ramp.
    Indexed(u8),
}

fn queried_color(index: usize) -> QueriedColor {
    if index == NamedColor::Foreground as usize {
        QueriedColor::Foreground
    } else if index == NamedColor::Background as usize {
        QueriedColor::Background
    } else if index == NamedColor::Cursor as usize {
        QueriedColor::Cursor
    } else if let Ok(index) = u8::try_from(index) {
        QueriedColor::Indexed(index)
    } else {
        QueriedColor::Foreground
    }
}

enum Reply {
    Bytes(Vec<u8>),
    Color(usize, Arc<dyn Fn(Rgb) -> String + Send + Sync + 'static>),
}

#[derive(Default)]
struct ListenerState {
    title: Option<String>,
    replies: Vec<Reply>,
    bell: bool,
    /// Latest accepted OSC 52 clipboard store. Never logged or Debug-printed.
    clipboard_store: Option<String>,
}

struct CoreListener {
    state: Arc<Mutex<ListenerState>>,
}

impl EventListener for CoreListener {
    fn send_event(&self, event: Event) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        match event {
            Event::Title(title) => state.title = Some(title),
            Event::ResetTitle => state.title = None,
            Event::Bell => state.bell = true,
            Event::PtyWrite(text) => state.replies.push(Reply::Bytes(text.into_bytes())),
            Event::ColorRequest(index, format) => {
                state.replies.push(Reply::Color(index, format));
            }
            Event::ClipboardStore(ClipboardType::Clipboard, text)
                if text.len() <= crate::input::PASTE_BYTE_LIMIT =>
            {
                state.clipboard_store = Some(text);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum OscState {
    #[default]
    Ground,
    Escape,
    Osc,
    OscEscape,
}

/// Incremental OSC metadata scanner. Runs beside the emulator and preserves
/// the byte stream.
///
/// It deliberately does not implement `Debug`: its buffer can hold terminal
/// content, and there is no safe reason to dump it.
#[derive(Default)]
struct OscScanner {
    state: OscState,
    buffer: Vec<u8>,
    overflow: bool,
    cwd: Option<PathBuf>,
    /// A folder reported while a command runs, after any in `cwd`.
    moving: Option<PathBuf>,
    probe: bool,
    events: Vec<ProtocolEvent>,
    resume: ResumeReports,
}

impl OscScanner {
    /// Scan `bytes`, returning how many were consumed. Stops right after the
    /// terminator of a capability probe so the caller can answer it in order.
    fn advance(&mut self, bytes: &[u8]) -> usize {
        let mut index = 0;
        while let Some(&byte) = bytes.get(index) {
            match self.state {
                OscState::Ground => {
                    let Some(escape) = memchr::memchr(0x1b, &bytes[index..]) else {
                        break;
                    };
                    index += escape;
                    self.state = OscState::Escape;
                }
                OscState::Escape => {
                    if byte == b']' {
                        self.buffer.clear();
                        self.overflow = false;
                        self.state = OscState::Osc;
                    } else {
                        self.state = OscState::Ground;
                    }
                }
                OscState::Osc => match byte {
                    0x07 => {
                        self.finish(1);
                        self.state = OscState::Ground;
                    }
                    0x1b => self.state = OscState::OscEscape,
                    byte => self.push(byte),
                },
                OscState::OscEscape => {
                    if byte == b'\\' {
                        self.finish(2);
                        self.state = OscState::Ground;
                    } else if byte == b']' {
                        // `ESC ]` inside an OSC starts a new one, as in vte.
                        self.buffer.clear();
                        self.overflow = false;
                        self.state = OscState::Osc;
                    } else {
                        // Not a string terminator; discard the OSC attempt.
                        self.state = OscState::Ground;
                    }
                }
            }
            index += 1;
            if self.probe {
                return index;
            }
        }
        bytes.len()
    }

    fn push(&mut self, byte: u8) {
        if self.buffer.len() < OSC_BUFFER_LIMIT {
            self.buffer.push(byte);
        } else {
            self.overflow = true;
        }
    }

    fn finish(&mut self, terminator_len: usize) {
        if !self.overflow {
            if let Some(path) = parse_osc7(&self.buffer) {
                self.cwd = Some(path);
                self.moving = None;
                self.events.push(ProtocolEvent::Prompt);
            } else if let Some(uri) = self.buffer.strip_prefix(b"7;+") {
                if let Some(path) = std::str::from_utf8(uri).ok().and_then(parse_file_uri) {
                    self.moving = Some(path);
                }
            } else if let Some(payload) = self.buffer.strip_prefix(b"7501;") {
                if self.buffer.len() <= PROTOCOL_SEQUENCE_LIMIT {
                    match parse_protocol(payload) {
                        Some(ProtocolEvent::Probe) => {
                            self.probe = true;
                            self.events.push(ProtocolEvent::Probe);
                        }
                        Some(event) => self.events.push(event),
                        None => {}
                    }
                }
            } else if let Some(payload) = self.buffer.strip_prefix(b"7577;") {
                self.resume.observe(payload, terminator_len);
            }
        }
        self.buffer.clear();
        self.overflow = false;
    }

    fn take_cwd(&mut self) -> Option<PathBuf> {
        self.cwd.take()
    }

    fn take_probe(&mut self) -> bool {
        std::mem::take(&mut self.probe)
    }

    fn take_events(&mut self) -> Vec<ProtocolEvent> {
        std::mem::take(&mut self.events)
    }
}

/// Map one OSC 7501 payload (the bytes after `7501;`) to an event.
///
/// `msg`, `kind` and unknown fields are skipped without being copied. `title`
/// is decoded only for `app=antigravity`. Anything malformed, scoped to an
/// unknown app, or describing an `id` row yields `None`.
fn parse_protocol(payload: &[u8]) -> Option<ProtocolEvent> {
    if payload == b"?" {
        return Some(ProtocolEvent::Probe);
    }
    let mut state: Option<&[u8]> = None;
    let mut app: Option<&[u8]> = None;
    let mut title: Option<&[u8]> = None;
    let mut has_id = false;
    for field in payload.split(|&b| b == b':') {
        let eq = field.iter().position(|&b| b == b'=')?;
        let (key, value) = (&field[..eq], &field[eq + 1..]);
        let slot = match key {
            b"state" => &mut state,
            b"app" => &mut app,
            b"title" => &mut title,
            b"id" => {
                has_id = true;
                continue;
            }
            b"" => return None,
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return None;
        }
    }
    if has_id {
        return None;
    }
    let parsed_app = match app {
        None => None,
        Some(PROTOCOL_APP_CLAUDE) => Some(ProtocolApp::ClaudeCode),
        Some(PROTOCOL_APP_ANTIGRAVITY) => Some(ProtocolApp::Antigravity),
        Some(_) => return None,
    };
    let state = match state? {
        b"clear" => return Some(ProtocolEvent::Clear { app: parsed_app }),
        b"idle" => ProtocolState::Idle,
        b"working" => ProtocolState::Working,
        b"done" => ProtocolState::Done,
        b"blocked" => ProtocolState::Blocked,
        b"error" => ProtocolState::Error,
        _ => return None,
    };
    let app = parsed_app?;
    let title = if app == ProtocolApp::Antigravity {
        title.and_then(decode_protocol_title)
    } else {
        None
    };
    Some(ProtocolEvent::Status { app, state, title })
}

/// Base64-decode, sanitize, and bound an OSC 7501 `title` field.
fn decode_protocol_title(encoded: &[u8]) -> Option<String> {
    let raw = decode_base64(encoded)?;
    let text = std::str::from_utf8(&raw).ok()?;
    let mut out = String::new();
    let mut count = 0usize;
    for ch in text.chars() {
        if count >= PROTOCOL_TITLE_MAX_CHARS {
            break;
        }
        if matches!(
            ch,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        ) {
            continue;
        }
        let mapped = if ch.is_control() { ' ' } else { ch };
        out.push(mapped);
        count += 1;
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Strict RFC 4648 standard Base64 decoder (with optional trailing `=` padding).
fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    if input.is_empty() || !input.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((input.len() / 4) * 3);
    let (chunks, _) = input.as_chunks::<4>();
    let last_index = chunks.len() - 1;
    for (idx, chunk) in chunks.iter().enumerate() {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c_pad = chunk[2] == b'=';
        let d_pad = chunk[3] == b'=';
        if (c_pad || d_pad) && idx != last_index {
            return None;
        }
        if c_pad && !d_pad {
            return None;
        }
        out.push((a << 2) | (b >> 4));
        if !c_pad {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if !d_pad {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Some(out)
}

fn parse_osc7(buffer: &[u8]) -> Option<PathBuf> {
    let text = std::str::from_utf8(buffer).ok()?;
    let (code, uri) = text.split_once(';')?;
    if code != "7" {
        return None;
    }
    parse_file_uri(uri)
}

/// Parse bounded local OSC 7 URIs. Authority is never a remote filesystem grant.
fn parse_file_uri(uri: &str) -> Option<PathBuf> {
    if let Some(path) = made_platform::local_cmd_prompt_cwd(uri) {
        return Some(path);
    }
    if uri.len() > 16_384
        || uri
            .bytes()
            .any(|b| !(b.is_ascii_alphanumeric() || b"-._~:/@!$&'()*+,;=%".contains(&b)))
    {
        return None;
    }
    let rest = uri.strip_prefix("file://")?;
    let slash = rest.find('/')?;
    let authority = &rest[..slash];
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let path = &rest[slash..];
    let decoded = percent_decode(path.as_bytes())?;
    let decoded = String::from_utf8(decoded).ok()?;
    made_platform::local_cwd_path(&decoded)
}

fn percent_decode(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[index + 1])?;
            let low = hex_value(bytes[index + 2])?;
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    Some(out)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
