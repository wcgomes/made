//! Reference screens: fixed escape-sequence streams are fed to a headless
//! `TerminalCore`, the grid is drawn through the app's grid renderer inside an
//! `egui_kittest` harness with the wgpu renderer, and the result is compared
//! with (or, under `UPDATE_SNAPSHOTS=1`, written as) PNG images.
//!
//! The images are the visual reference a different grid renderer is judged
//! against: `MADE_REF_SCREENS_DIR` names the directory (default
//! `tests/snapshots/terminal`, relative to the crate), and `draw_grid` is the
//! only step that touches the renderer. It draws through the GPU grid
//! callback by default; `MADE_REF_SCREENS_RENDERER=old` draws with the old
//! painter path, which is how the images in `old/` were made.
//!
//! Needs a wgpu adapter and runs on macOS only; elsewhere, or without an
//! adapter, the test reports why on stderr and returns.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use eframe::egui::{self, vec2};
use eframe::egui_wgpu::{RenderState, RendererOptions};
use egui_kittest::{
    wgpu::{create_render_state, default_wgpu_setup, WgpuTestRenderer},
    Harness, SnapshotOptions, SnapshotResults,
};
use egui_system_font_provider::SystemFontProvider;
use made_app::grid_gpu::{
    paint_callback, CursorPaint, GridCallback, GridGeometry, GridShared, PaneId, RecordParams,
    RecordStore,
};
use made_app::render::{
    cursor_painted, install_terminal_font, terminal_content_layout, CellMetrics, CellPoint,
    GridPalette, GridRenderer, PaintOptions, SelectionRange, DEFAULT_FONT_SIZE,
};
use made_terminal::{CursorShape, TerminalCore, TerminalDamage, TerminalSize, TerminalSnapshot};

const PIXELS_PER_POINT: [f32; 3] = [1.0, 1.5, 2.0];
/// Points of margin around the grid; the grid itself is centered in it.
const MARGIN: f32 = 8.0;
const FAILED_PIXEL_FRACTION: f64 = 0.001;

/// What one screen draws: the terminal state plus the renderer that caches it.
struct CoreState {
    snapshot: TerminalSnapshot,
    selection: Option<SelectionRange>,
    renderer: GridRenderer,
    palette: GridPalette,
    /// The records of the GPU path, and the id its GPU state is filed under.
    store: Arc<RecordStore>,
    id: PaneId,
    /// Draw with the old painter path.
    old_path: bool,
}

/// One reference screen: a name, a grid size, the bytes that produce it, and
/// the view state the bytes cannot express.
struct Screen {
    name: &'static str,
    rows: usize,
    cols: usize,
    bytes: String,
    cursor_shape: Option<CursorShape>,
    selection: Option<SelectionRange>,
    focused: bool,
    /// Add the system font provider the app adds, so glyphs the bundled
    /// faces lack draw from the machine's fonts.
    system_fonts: bool,
}

impl Screen {
    fn new(name: &'static str, rows: usize, cols: usize, bytes: impl Into<String>) -> Self {
        Self {
            name,
            rows,
            cols,
            bytes: bytes.into(),
            cursor_shape: None,
            selection: None,
            focused: true,
            system_fonts: false,
        }
    }
}

/// Whether the screens are drawn by the old painter path
/// (`MADE_REF_SCREENS_RENDERER=old`) instead of the GPU callback.
fn old_path() -> bool {
    std::env::var("MADE_REF_SCREENS_RENDERER").is_ok_and(|value| value == "old")
}

/// The single drawing step: paint `state` into `ui` with the grid renderer,
/// through the GPU callback unless the old path is asked for.
fn draw_grid(ui: &mut egui::Ui, state: &mut CoreState, options: PaintOptions) {
    // Only the bundled faces are installed, so the machine's fonts cannot
    // change the images; a glyph none has draws as tofu (the harness's own
    // default is to panic).
    ui.ctx()
        .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    let pane = ui.ctx().content_rect();
    let content = terminal_content_layout(pane, options.metrics, true, 0.0);
    let palette = state.palette;
    ui.painter().rect_filled(
        pane,
        0.0,
        egui::Color32::from_rgb(
            palette.background[0],
            palette.background[1],
            palette.background[2],
        ),
    );
    let damage = TerminalDamage {
        full: true,
        lines: Vec::new(),
    };
    state
        .renderer
        .frame(&state.snapshot, &damage, state.selection, &palette);
    if state.old_path {
        state.renderer.paint(
            ui.painter(),
            &content,
            state.snapshot.cursor,
            options,
            &palette,
        );
        return;
    }
    let ctx = ui.ctx().clone();
    let shared = GridShared::get(&ctx).expect("the harness installs the shared GPU state");
    let pixels_per_point = ctx.pixels_per_point();
    {
        let mut atlas = shared.atlas.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::make_mut(&mut state.store).sync(
            &mut state.renderer,
            &palette,
            &mut atlas,
            &ctx,
            RecordParams {
                origin: content.origin,
                font_size: options.font_size,
                metrics: options.metrics,
                pixels_per_point,
            },
        );
    }
    GridShared::end_frame(&ctx);
    let cursor = state.snapshot.cursor;
    let callback = GridCallback {
        pane: state.id,
        target_format: shared.target_format,
        evictions: shared.evictions.clone(),
        atlas: Arc::clone(&shared.atlas),
        store: Arc::clone(&state.store),
        geometry: GridGeometry {
            origin: content.origin,
            metrics: options.metrics,
            pixels_per_point,
            cols: state.snapshot.size.cols,
            rows: state.snapshot.size.rows,
        },
        cursor: cursor_painted(cursor, options).then_some(CursorPaint {
            col: cursor.col,
            row: cursor.row,
            shape: cursor.shape,
            focused: options.focused,
            color: palette.cursor,
        }),
    };
    ui.painter()
        .add(paint_callback(content.grid_rect, callback));
}

fn snapshot_dir() -> PathBuf {
    std::env::var_os("MADE_REF_SCREENS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("tests/snapshots/terminal"))
}

/// Cell metrics of the terminal font, measured as the app does.
fn measure_metrics() -> CellMetrics {
    let ctx = egui::Context::default();
    install_terminal_font(&ctx);
    ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    // Fonts take effect at the start of the next pass.
    ctx.run_ui(egui::RawInput::default(), |_| {})
        .textures_delta
        .clear();
    CellMetrics::from_context(&ctx, DEFAULT_FONT_SIZE)
}

fn build_state(screen: &Screen, metrics: CellMetrics) -> CoreState {
    let size = TerminalSize {
        rows: screen.rows,
        cols: screen.cols,
    };
    let mut core = TerminalCore::with_size(size, 0);
    core.feed(screen.bytes.as_bytes());
    let mut snapshot = core.snapshot();
    if let Some(shape) = screen.cursor_shape {
        snapshot.cursor.shape = shape;
    }
    CoreState {
        snapshot,
        selection: screen.selection,
        renderer: GridRenderer::new(metrics),
        palette: GridPalette::default(),
        store: Arc::new(RecordStore::new()),
        id: PaneId::next(),
        old_path: old_path(),
    }
}

fn render_screen(
    screen: &Screen,
    metrics: CellMetrics,
    ppp: f32,
    dir: &std::path::Path,
    render_state: RenderState,
    results: &mut SnapshotResults,
) {
    let size = TerminalSize {
        rows: screen.rows,
        cols: screen.cols,
    };
    let grid = metrics.pixel_size(size);
    let points = grid + vec2(MARGIN * 2.0, MARGIN * 2.0);
    let system_fonts = screen.system_fonts;
    let mut state = build_state(screen, metrics);
    let options = PaintOptions {
        font_size: DEFAULT_FONT_SIZE,
        metrics,
        focused: screen.focused,
        cursor_blink_on: true,
    };
    let mut harness = Harness::builder()
        .with_size(points)
        .with_pixels_per_point(ppp)
        .with_context_setup({
            let render_state = render_state.clone();
            move |ctx| {
                GridShared::install(ctx, &render_state);
                install_terminal_font(ctx);
                if system_fonts {
                    ctx.add_font_provider(Arc::new(SystemFontProvider::new()));
                }
            }
        })
        .renderer(WgpuTestRenderer::from_render_state(render_state))
        .build_ui(move |ui| draw_grid(ui, &mut state, options));
    // The font installed by the context setup applies from the next pass.
    harness.run();
    harness.run();

    let width = (points.x * ppp).round() as u64;
    let height = (points.y * ppp).round() as u64;
    let max_failed = (FAILED_PIXEL_FRACTION * (width * height) as f64).floor() as usize;
    let snapshot_options = SnapshotOptions::new()
        .threshold(0.6)
        .max_failed_pixels(max_failed)
        .output_path(dir);
    harness.snapshot_options(format!("{}@{ppp:.1}", screen.name), &snapshot_options);
    results.extend_harness(&mut harness);
}

fn screens() -> Vec<Screen> {
    let mut screens = vec![
        Screen::new(
            "shell-prompt",
            6,
            60,
            "\x1b[1;32mwyller@made\x1b[0m:\x1b[1;34m~/Repos/made\x1b[0m$ cargo test\r\n\
             \x1b[2m   Compiling\x1b[0m made-app v0.1.0\r\n\
             \x1b[1;32m    Finished\x1b[0m test profile in 3.21s\r\n\
             \x1b[1;32mwyller@made\x1b[0m:\x1b[1;34m~/Repos/made\x1b[0m$ ",
        ),
        Screen::new("opencode-frame", 12, 72, opencode_frame()),
        Screen::new(
            "claude-frame",
            10,
            64,
            "\x1b[38;2;217;119;87m\u{2722} Claude Code\x1b[0m \x1b[2mv2.0\x1b[0m\r\n\
             \r\n\
             \x1b[38;2;217;119;87m\u{23fa}\x1b[0m Reading crates/made-app/src/render.rs\r\n\
             \x1b[2m  \u{23bf}  Read 2400 lines\x1b[0m\r\n\
             \x1b[38;2;217;119;87m\u{23fa}\x1b[0m Updating the grid renderer\r\n\
             \x1b[2m  \u{23bf}  \x1b[0m\x1b[32m+42\x1b[0m \x1b[31m-17\x1b[0m\r\n\
             \x1b[38;2;217;119;87m\u{2722}\x1b[0m \u{2733} \u{2736} \u{2737} \u{273b} \u{273d} Thinking\u{2026}\r\n\
             \r\n\
             \x1b[38;5;240m\u{2500}\x1b[0m\r\n\
             \x1b[1m\u{276f}\x1b[0m \x1b[7m \x1b[0m  \x1b[2m\u{23f5}\u{23f5} accept edits on\x1b[0m",
        ),
        Screen::new(
            "box-drawing",
            14,
            48,
            "\u{250c}\u{2500}\u{252c}\u{2500}\u{2510} \u{2554}\u{2550}\u{2566}\u{2550}\u{2557} \u{256d}\u{2500}\u{2500}\u{2500}\u{256e} \u{250f}\u{2501}\u{2533}\u{2501}\u{2513}\r\n\
             \u{2502} \u{2502} \u{2502} \u{2551} \u{2551} \u{2551} \u{2502}   \u{2502} \u{2503} \u{2503} \u{2503}\r\n\
             \u{251c}\u{2500}\u{253c}\u{2500}\u{2524} \u{2560}\u{2550}\u{256c}\u{2550}\u{2563} \u{2502}   \u{2502} \u{2523}\u{2501}\u{254b}\u{2501}\u{252b}\r\n\
             \u{2502} \u{2502} \u{2502} \u{2551} \u{2551} \u{2551} \u{2570}\u{2500}\u{2500}\u{2500}\u{256f} \u{2503} \u{2503} \u{2503}\r\n\
             \u{2514}\u{2500}\u{2534}\u{2500}\u{2518} \u{255a}\u{2550}\u{2569}\u{2550}\u{255d}  \u{2554}\u{2550}\u{2557}  \u{2517}\u{2501}\u{253b}\u{2501}\u{251b}\r\n\
             \r\n\
             \u{2580}\u{2581}\u{2582}\u{2583}\u{2584}\u{2585}\u{2586}\u{2587}\u{2588}\u{2589}\u{258a}\u{258b}\u{258c}\u{258d}\u{258e}\u{258f}\r\n\
             \u{2590}\u{2591}\u{2592}\u{2593}\u{2594}\u{2595}\u{2596}\u{2597}\u{2598}\u{2599}\u{259a}\u{259b}\u{259c}\u{259d}\u{259e}\u{259f}\r\n\
             \x1b[36m\u{2591}\u{2591}\u{2591}\x1b[0m\x1b[33m\u{2592}\u{2592}\u{2592}\x1b[0m\x1b[35m\u{2593}\u{2593}\u{2593}\x1b[0m\x1b[41m\u{2593}\u{2593}\u{2593}\x1b[0m\r\n\
             \r\n\
             \u{2800}\u{2801}\u{2803}\u{2807}\u{280f}\u{281f}\u{283f}\u{287f}\u{28ff} \u{28c0}\u{2840}\u{2844}\u{2846}\u{2876}\u{28f6}\u{28fe}\r\n\
             \x1b[32m\u{28f0}\u{28e4}\u{28c6}\u{2847}\u{280f}\u{281b}\u{2833}\u{28e6}\u{28f4}\x1b[0m",
        ),
        Screen::new("colors-attributes", 24, 64, colors_attributes()),
        wide_glyphs("wide-glyphs", false),
        wide_glyphs("wide-glyphs-system", true),
        Screen::new(
            "missing-glyphs",
            4,
            32,
            "private: [\u{e000}] [\u{f8ff}]\r\n\
             math: [\u{1d400}] [\u{1d7d8}]\r\n\
             plane 16: [\u{10fffd}]\r\n\
             after: ok",
        ),
    ];

    let mut selection = Screen::new(
        "selection",
        6,
        40,
        "first line of selected text\r\n\
         second line with \x1b[1mbold\x1b[0m and \x1b[31mred\x1b[0m\r\n\
         third \u{754c}\u{9762} wide line\r\n\
         fourth line stays plain\r\n\
         fifth line\r\n\
         sixth line",
    );
    selection.selection = Some(SelectionRange::new(
        CellPoint::new(0, 6),
        CellPoint::new(3, 11),
    ));
    screens.push(selection);

    for (shape_name, shape, decscusr) in [
        ("block", CursorShape::Block, "\x1b[2 q"),
        ("underline", CursorShape::Underline, "\x1b[4 q"),
        ("bar", CursorShape::Bar, "\x1b[6 q"),
        ("hollow", CursorShape::HollowBlock, "\x1b[2 q"),
    ] {
        for (focus_name, focused) in [("focused", true), ("unfocused", false)] {
            let name: &'static str =
                Box::leak(format!("cursor-{shape_name}-{focus_name}").into_boxed_str());
            let mut screen = Screen::new(
                name,
                3,
                20,
                format!("{decscusr}cursor on a cell\r\nsecond row\x1b[1;11H"),
            );
            screen.cursor_shape = Some(shape);
            screen.focused = focused;
            screens.push(screen);
        }
    }
    screens
}

/// CJK, emoji and a ZWJ sequence. With `system_fonts` they draw through the
/// system fallback as in the app; without, as tofu from the bundled faces.
fn wide_glyphs(name: &'static str, system_fonts: bool) -> Screen {
    let mut screen = Screen::new(
        name,
        8,
        40,
            "CJK: \u{65e5}\u{672c}\u{8a9e}\u{306e}\u{30c6}\u{30b9}\u{30c8} \u{d55c}\u{ad6d}\u{c5b4}\r\n\
         Mixed: a\u{754c}b\u{c0}c\u{4e16}d\r\n\
         Emoji: \u{1f600} \u{1f680} \u{1f9ea} \u{2705}\r\n\
         ZWJ: \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466} \u{1f3f3}\u{fe0f}\u{200d}\u{1f308}\r\n\
         Marks: e\u{301} a\u{308} \u{1f44d}\u{1f3fd}\r\n\
         \x1b[41m\u{65e5}\x1b[0m\x1b[7m\u{672c}\x1b[0m\x1b[4m\u{8a9e}\x1b[0m|",
    );
    screen.system_fonts = system_fonts;
    screen
}

/// A 72-column framed OpenCode-like screen: box drawing, colors, a selected
/// row, inverse chips and a prompt.
fn opencode_frame() -> String {
    const WIDTH: usize = 72;
    let edge = "\x1b[38;5;240m";
    let row = |left: &str, content: &str, right: &str| {
        let visible = visible_width(content);
        let pad = " ".repeat(WIDTH - 2 - visible);
        format!("{edge}{left}\x1b[0m{content}{pad}{edge}{right}\x1b[0m\r\n")
    };
    let title = " OpenCode ";
    let mut out = format!(
        "{edge}\u{250c}\u{2500}\u{2500}\x1b[1;38;5;45m{title}\x1b[0;38;5;240m{}\u{2510}\x1b[0m\r\n",
        "\u{2500}".repeat(WIDTH - 4 - title.len())
    );
    out.push_str(&row(
        "\u{2502}",
        " \x1b[38;2;130;170;255mmade\x1b[0m \x1b[2m\u{b7} session 3\x1b[0m",
        "\u{2502}",
    ));
    out.push_str(&row(
        "\u{251c}",
        &format!(
            "\x1b[48;2;30;40;60m{:<70}\x1b[0m",
            "  Refactor the renderer to batch glyph runs"
        ),
        "\u{2524}",
    ));
    out.push_str(&row(
        "\u{2502}",
        " \x1b[32m+\x1b[0m added  \x1b[31m-\x1b[0m removed  \x1b[33m~\x1b[0m changed",
        "\u{2502}",
    ));
    out.push_str(&row(
        "\u{2502}",
        " \x1b[7m build \x1b[0m \x1b[7m test \x1b[0m \x1b[7m lint \x1b[0m",
        "\u{2502}",
    ));
    out.push_str(&format!(
        "{edge}\u{2514}{}\u{2518}\x1b[0m\r\n",
        "\u{2500}".repeat(WIDTH - 2)
    ));
    out.push_str("\r\n\x1b[38;5;240m\u{2503}\x1b[0m ask anything\x1b[38;5;240m \u{2588}\x1b[0m");
    out
}

/// Printable characters in `text`, ignoring SGR escape sequences.
fn visible_width(text: &str) -> usize {
    let mut width = 0;
    let mut in_escape = false;
    for ch in text.chars() {
        match (in_escape, ch) {
            (false, '\x1b') => in_escape = true,
            (true, 'm') => in_escape = false,
            (false, _) => width += 1,
            _ => {}
        }
    }
    width
}

/// 16 named colors as foreground and background, a 256-color sample, a
/// truecolor ramp, and every attribute the renderer maps.
fn colors_attributes() -> String {
    let mut out = String::new();
    out.push_str("named fg: ");
    for color in 0..16 {
        let code = if color < 8 { 30 + color } else { 82 + color };
        out.push_str(&format!("\x1b[{code}m{color:x}\x1b[0m"));
    }
    out.push_str("\r\nnamed bg: ");
    for color in 0..16 {
        let code = if color < 8 { 40 + color } else { 92 + color };
        out.push_str(&format!("\x1b[{code}m \x1b[0m"));
    }
    out.push_str("\r\n256 cube: ");
    for color in (16..232).step_by(4) {
        out.push_str(&format!("\x1b[48;5;{color}m \x1b[0m"));
    }
    out.push_str("\r\n256 gray: ");
    for color in 232..256 {
        out.push_str(&format!("\x1b[48;5;{color}m \x1b[0m"));
    }
    out.push_str("\r\ntruecolor: ");
    for step in 0..48 {
        let value = step * 5;
        out.push_str(&format!(
            "\x1b[48;2;{value};{};{}m \x1b[0m",
            255 - value,
            128
        ));
    }
    out.push_str("\r\n\x1b[38;2;255;128;0mtruecolor fg\x1b[0m \x1b[38;5;208m256 fg\x1b[0m\r\n");
    for (label, code) in [
        ("bold", "1"),
        ("dim", "2"),
        ("italic", "3"),
        ("underline", "4"),
        ("strike", "9"),
        ("inverse", "7"),
        ("hidden", "8"),
        ("bold italic", "1;3"),
        ("bold underline strike", "1;4;9"),
    ] {
        out.push_str(&format!(
            "\x1b[{code}m{label}\x1b[0m|visible after {label}\r\n"
        ));
    }
    out.push_str("\x1b[1;31mbold red\x1b[0m \x1b[2;32mdim green\x1b[0m \x1b[7;34minverse blue\x1b[0m \x1b[38;2;255;200;0;48;2;0;60;120minverse truecolor\x1b[0m\r\n");
    out.push_str(
        "\x1b[4;38;2;255;0;128munderline truecolor\x1b[0m \x1b[9;36mstrike cyan\x1b[0m\r\n",
    );
    out
}

/// Why the screens cannot be rendered here, if they cannot.
fn skip_reason() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return Some("reference screens are captured on macOS only".to_owned());
    }
    None
}

/// A fresh render state (kittest wants one for every harness).
fn new_render_state() -> Result<RenderState, String> {
    catch_unwind(AssertUnwindSafe(|| {
        create_render_state(default_wgpu_setup(), RendererOptions::PREDICTABLE)
    }))
    .map_err(|panic| {
        let reason = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_else(|| "unknown error".to_owned());
        format!("no wgpu adapter available: {reason}")
    })
}

#[test]
fn reference_screens_match_the_snapshots() {
    if let Some(reason) = skip_reason() {
        eprintln!("skipping reference screens: {reason}");
        return;
    }
    // Fail early, and skip, when the machine has no adapter at all.
    if let Err(reason) = new_render_state() {
        eprintln!("skipping reference screens: {reason}");
        return;
    }
    let dir = snapshot_dir();
    let metrics = measure_metrics();
    let mut results = SnapshotResults::new();
    for screen in screens() {
        for ppp in PIXELS_PER_POINT {
            let renderer = new_render_state().expect("adapter was available a moment ago");
            render_screen(&screen, metrics, ppp, &dir, renderer, &mut results);
        }
    }
}

/// Compare the images of two directories screen by screen and write
/// `old | new | difference (amplified x8)` side by side into
/// `target/ref-compare/`, with the count of pixels that differ under the
/// snapshot threshold. Run by hand after producing both sets:
///
/// ```text
/// MADE_REF_SCREENS_RENDERER=old MADE_REF_SCREENS_DIR=tests/snapshots/terminal/old UPDATE_SNAPSHOTS=1 cargo test -p made-app --test reference_screens
/// MADE_REF_SCREENS_DIR=tests/snapshots/terminal/new UPDATE_SNAPSHOTS=1 cargo test -p made-app --test reference_screens
/// cargo test -p made-app --test reference_screens -- --ignored compare_sets --nocapture
/// ```
///
/// `MADE_REF_COMPARE_OLD` and `MADE_REF_COMPARE_NEW` name the directories
/// (defaults `tests/snapshots/terminal/old` and `.../new`).
#[test]
#[ignore = "run by hand to compare two sets of reference images"]
fn compare_sets() {
    use image::{Rgba, RgbaImage};

    let dir_of = |var: &str, default: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(default))
    };
    let old_dir = dir_of("MADE_REF_COMPARE_OLD", "tests/snapshots/terminal/old");
    let new_dir = dir_of("MADE_REF_COMPARE_NEW", "tests/snapshots/terminal/new");
    let out_dir = PathBuf::from("../../target/ref-compare");
    let work_dir = out_dir.join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let mut names: Vec<String> = std::fs::read_dir(&new_dir)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let stem = name.strip_suffix(".png")?;
            (!stem.ends_with(".diff") && !stem.ends_with(".old") && !stem.ends_with(".new"))
                .then(|| stem.to_owned())
        })
        .collect();
    names.sort();
    let mut summary = String::new();
    for name in &names {
        let old = image::open(old_dir.join(format!("{name}.png")))
            .unwrap()
            .to_rgba8();
        let new = image::open(new_dir.join(format!("{name}.png")))
            .unwrap()
            .to_rgba8();
        assert_eq!(old.dimensions(), new.dimensions(), "{name}: sizes differ");
        let (width, height) = old.dimensions();
        let allowed = (FAILED_PIXEL_FRACTION * f64::from(width) * f64::from(height)).floor();
        // The count kittest's comparison reports at its threshold.
        std::fs::copy(
            old_dir.join(format!("{name}.png")),
            work_dir.join(format!("{name}.png")),
        )
        .unwrap();
        let options = SnapshotOptions::new()
            .threshold(0.6)
            .max_failed_pixels(0)
            .output_path(&work_dir);
        let failing = match egui_kittest::try_image_snapshot_options(&new, name, &options) {
            Ok(()) => 0,
            Err(egui_kittest::SnapshotError::Diff { diff, .. }) => diff,
            Err(error) => panic!("{name}: {error:?}"),
        };

        let mut differing = 0_u64;
        let mut worst = 0_u8;
        let mut sheet = RgbaImage::from_pixel(width * 3 + 8, height, Rgba([40, 40, 40, 255]));
        for y in 0..height {
            for x in 0..width {
                let (a, b) = (old.get_pixel(x, y), new.get_pixel(x, y));
                let mut amplified = [0, 0, 0, 255];
                let mut delta = 0;
                for channel in 0..3 {
                    let d = a[channel].abs_diff(b[channel]);
                    delta = delta.max(d);
                    amplified[channel] = d.saturating_mul(8);
                }
                differing += u64::from(delta > 0);
                worst = worst.max(delta);
                sheet.put_pixel(x, y, *a);
                sheet.put_pixel(x + width + 4, y, *b);
                sheet.put_pixel(x + 2 * (width + 4), y, Rgba(amplified));
            }
        }
        sheet.save(out_dir.join(format!("{name}.png"))).unwrap();
        let line = format!(
            "{name}: {failing} differing at threshold 0.6 (allowed {allowed}), {differing} of {} pixels differ at all, worst channel delta {worst}\n",
            u64::from(width) * u64::from(height)
        );
        print!("{line}");
        summary.push_str(&line);
    }
    std::fs::write(out_dir.join("summary.txt"), summary).unwrap();
}
