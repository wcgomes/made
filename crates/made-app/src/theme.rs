//! “Calm Editor” design tokens and egui theme installation.
//!
//! The contract is `specs/changes/archive/20261029-made-ui-ux-v1/design.md`. The terminal card is glass on its
//! primary screen and opaque for alternate-screen TUIs; preview and picker surfaces stay opaque.
//! The Explorer card uses semi-transparent dark fills as an in-app frosted-glass approximation.
//! A native backdrop (macOS vibrancy or Windows Acrylic) can be layered behind the window when the
//! platform supports it; the in-app explorer glass remains legible on its own and stays the
//! default on every platform without that effect. The workspace header floats directly over the
//! clear/native backdrop with no band fill, border, shadow, or highlight. Keep the palette and
//! geometry here rather than scattering literals through the views.

use eframe::egui::style::{WidgetVisuals, Widgets};
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    self, epaint::FontColorTransferFunction, Color32, CornerRadius, FontId, Frame, Margin,
    RichText, Shadow, Stroke, StrokeKind, TextFormat, TextStyle, Ui, UiBuilder, Visuals,
};
use egui_extras::loaders::svg_loader::SvgLoader;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Global kill switch for the translucent native window.
///
/// When `false`, no transparency is requested and [`clear_color`] is opaque.
/// The rest of the UI is identical; it simply renders on the solid backdrop.
pub const TRANSLUCENT_WINDOW: bool = true;

// ── Colors ──────────────────────────────────────────────────────────────────

// The fallback clear color is deliberately dark: alpha 215 keeps the window
// slightly translucent without making text chase a bright desktop when no
// native material is applied. When a native compositor backdrop is active,
// alpha 135 lets the OS material read through; the glass fills below carry the
// text contrast.
pub const BG_CLEAR: Color32 = Color32::from_rgba_unmultiplied_const(10, 11, 14, 215);
pub const BG_CLEAR_NATIVE: Color32 = Color32::from_rgba_unmultiplied_const(10, 11, 14, 135);
pub const BG_CLEAR_SOLID: Color32 = Color32::from_rgb(10, 11, 14);
pub const BG_CHROME: Color32 = Color32::from_rgb(20, 22, 27);
pub const BG_CARD: Color32 = Color32::from_rgb(23, 26, 32);
pub const BG_HEADER: Color32 = Color32::from_rgb(20, 23, 28);
pub const BG_DEEP: Color32 = Color32::from_rgb(18, 21, 26);
pub const BG_TERMINAL: Color32 = Color32::from_rgb(11, 13, 16);
/// Primary-screen terminal card fill: the `BG_TERMINAL` RGB at glass alpha.
/// This is the sole glass layer; body/chrome overlays are transparent.
pub const BG_TERMINAL_GLASS: Color32 = Color32::from_rgba_unmultiplied_const(11, 13, 16, 160);
/// The card of a chat, in the same tone: lighter glass over a native backdrop,
/// which blurs what is behind the window, and close to opaque without one.
pub const BG_CHAT_GLASS: Color32 = Color32::from_rgba_unmultiplied_const(11, 13, 16, 188);
pub const BG_CHAT_GLASS_NATIVE: Color32 = BG_TERMINAL_GLASS;
pub const BG_ELEVATED: Color32 = Color32::from_rgb(27, 31, 38);
pub const BG_HOVER: Color32 = Color32::from_rgb(29, 33, 41);
pub const BG_SELECTED: Color32 = Color32::from_rgb(34, 42, 53);
/// Inactive workspace-tab fill: translucent black over the window backdrop.
pub const BG_TAB_IDLE: Color32 = Color32::from_rgba_unmultiplied_const(0, 0, 0, 84);
/// Workspace-tab hover fill: opaque dark green-gray. Inactive hover paints no stroke.
pub const BG_TAB_HOVER: Color32 = Color32::from_rgb(0x15, 0x1C, 0x18);
/// Selected workspace-tab fill: opaque dark gray with a green undertone.
pub const BG_TAB_SELECTED: Color32 = Color32::from_rgb(0x1B, 0x23, 0x1F);

// Frosted-glass approximation for the Explorer card. The RGB values preserve
// the opaque tonal colors. Alpha 188–194 leaves the dark backdrop visible while
// keeping primary/secondary text contrast intact; these fills are used with or
// without a native backdrop. The header has no persistent band fill.
pub const BG_CARD_GLASS: Color32 = Color32::from_rgba_unmultiplied_const(23, 26, 32, 188);
pub const BG_HEADER_GLASS: Color32 = Color32::from_rgba_unmultiplied_const(20, 23, 28, 194);
// Native-backdrop Explorer tints: very discreet so the macOS HudWindow or
// Windows Acrylic material reads through. The fallback glass above remains
// unchanged and is used whenever the native effect is not actually applied.
pub const BG_CARD_GLASS_NATIVE: Color32 = Color32::from_rgba_unmultiplied_const(23, 26, 32, 24);
pub const BG_HEADER_GLASS_NATIVE: Color32 = Color32::from_rgba_unmultiplied_const(20, 23, 28, 32);
pub const GLASS_HIGHLIGHT: Color32 = Color32::from_rgba_unmultiplied_const(255, 255, 255, 12);
pub const GLASS_SHADOW: Color32 = Color32::from_rgba_unmultiplied_const(0, 0, 0, 58);

pub const BORDER: Color32 = Color32::from_rgb(38, 43, 52);
pub const BORDER_HEADER: Color32 = Color32::from_rgb(32, 37, 45);
pub const BORDER_CONTROL: Color32 = Color32::from_rgb(94, 105, 123);
pub const BORDER_CONTROL_HOVER: Color32 = Color32::from_rgb(122, 132, 148);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 232, 236);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(188, 194, 204);
pub const TEXT_TERTIARY: Color32 = Color32::from_rgb(154, 162, 176);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(122, 132, 148);

/// Inactive header-tab label opacity.
pub const TAB_INACTIVE_OPACITY: f32 = 0.72;
/// Inactive header-icon opacity.
pub const ICON_INACTIVE_OPACITY: f32 = 0.80;

/// Secondary label tone for an inactive header tab.
pub fn inactive_tab_text() -> Color32 {
    TEXT_SECONDARY.gamma_multiply(TAB_INACTIVE_OPACITY)
}

/// Glyph tone for an inactive header action.
pub fn inactive_icon_color() -> Color32 {
    TEXT_TERTIARY.gamma_multiply(ICON_INACTIVE_OPACITY)
}

pub const ACCENT: Color32 = Color32::from_rgb(0x8B, 0xD5, 0xA7);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0xA3, 0xE3, 0xBA);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0x72, 0xBF, 0x8E);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(0x08, 0x14, 0x0D);
pub const ACCENT_TINT: Color32 = Color32::from_rgb(0x26, 0x35, 0x2C);

pub const SUCCESS: Color32 = Color32::from_rgb(0x4F, 0xCF, 0xA8);
pub const SUCCESS_TINT: Color32 = Color32::from_rgb(35, 47, 47);
pub const WARNING: Color32 = Color32::from_rgb(233, 184, 114);
pub const WARNING_TINT: Color32 = Color32::from_rgb(48, 45, 42);
pub const ERROR: Color32 = Color32::from_rgb(229, 138, 138);
pub const ERROR_TINT: Color32 = Color32::from_rgb(48, 39, 45);
pub const INFO: Color32 = Color32::from_rgb(143, 184, 232);
pub const INFO_TINT: Color32 = Color32::from_rgb(37, 45, 56);
/// Information that is to be noticed while it holds.
pub const INFO_BAND: Color32 = Color32::from_rgb(43, 65, 94);
pub const VIOLET: Color32 = Color32::from_rgb(0xBB, 0xA2, 0xEA);
pub const PINK: Color32 = Color32::from_rgb(0xE3, 0x9B, 0xC1);
pub const FOCUS: Color32 = Color32::from_rgb(0xB8, 0xF0, 0xC9);

pub const SCROLL_TRACK: Color32 = Color32::from_rgb(20, 23, 29);
pub const SCROLL_THUMB: Color32 = Color32::from_rgb(98, 108, 125);
pub const SCROLL_THUMB_HOVER: Color32 = Color32::from_rgb(122, 132, 148);

// Terminal palette (also exported to the grid renderer).
pub const TERMINAL_BACKGROUND: [u8; 3] = [11, 13, 16];
pub const TERMINAL_FOREGROUND: [u8; 3] = [215, 221, 231];
pub const TERMINAL_CURSOR: [u8; 3] = TERMINAL_FOREGROUND;
pub const TERMINAL_SELECTION_BACKGROUND: [u8; 3] = [46, 58, 78];
pub const TERMINAL_SELECTION_FOREGROUND: [u8; 3] = [255, 255, 255];
pub const TERMINAL_BRIGHT_BLACK: [u8; 3] = [112, 123, 142];

// ── Floating shadows ────────────────────────────────────────────────────────

pub const SHADOW_FLOAT: Shadow = Shadow {
    offset: [0, 12],
    blur: 32,
    spread: 0,
    color: Color32::from_black_alpha(120),
};
pub const SHADOW_POPUP: Shadow = Shadow {
    offset: [0, 6],
    blur: 18,
    spread: 0,
    color: Color32::from_black_alpha(100),
};
/// Under the cards of the chat, which lie on [`BG_CARD`].
pub const SHADOW_CARD: Shadow = Shadow {
    offset: [0, 10],
    blur: 30,
    spread: 0,
    color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 72),
};
/// Under a menu or a list of the chat.
pub const SHADOW_MENU: Shadow = Shadow {
    offset: [0, 16],
    blur: 40,
    spread: 0,
    color: Color32::from_rgba_unmultiplied_const(0, 0, 0, 107),
};
pub const SHADOW_TOAST: Shadow = Shadow {
    offset: [0, 4],
    blur: 14,
    spread: 0,
    color: Color32::from_black_alpha(90),
};

// ── Typography ──────────────────────────────────────────────────────────────

pub const HERO_SIZE: f32 = 22.0;
pub const BODY_SIZE: f32 = 12.5;
pub const BUTTON_SIZE: f32 = 12.0;
pub const SECTION_SIZE: f32 = 10.5;
pub const SMALL_SIZE: f32 = 10.0;
pub const META_SIZE: f32 = 10.5;
pub const MONO_SIZE: f32 = 13.0;
pub const PREVIEW_LINE_HEIGHT: f32 = 18.0;
/// Inactive workspace/session tab label size.
pub const TAB_FONT_SIZE: f32 = 12.5;
/// Selected tab label size; the quiet non-color selection cue.
pub const TAB_SELECTED_FONT_SIZE: f32 = 13.0;

/// Monospace wordmark shown in workspace and picker chrome.
pub const WORDMARK: &str = "MADE";
/// Picker wordmark hover text.
pub const WORDMARK_TOOLTIP: &str = "Minimal Agentic Development Environment";
/// Tooltip and accessibility name of the header MADE wordmark trigger.
pub const WORDMARK_ABOUT_TOOLTIP: &str = "About";
/// Tooltip and accessibility name of the wordmark while an update is ready.
pub const WORDMARK_ABOUT_UPDATE_TOOLTIP: &str = "About, update ready";
/// Radius of the wordmark's update-ready accent dot.
pub const UPDATE_DOT_RADIUS: f32 = 2.5;
/// Clear space between the wordmark's last glyph ink and the update dot.
pub const UPDATE_DOT_INK_GAP: f32 = 3.0;
/// Wordmark font size.
pub const WORDMARK_SIZE: f32 = 14.0;
/// Wordmark tracking in points.
pub const WORDMARK_SPACING: f32 = 1.8;
/// Gap between the tab strip and the right-side wordmark, and between the
/// wordmark and the first right icon.
pub const WORDMARK_GAP_WIDE: f32 = 24.0;
/// Compact wordmark breathing gap on both sides.
pub const WORDMARK_GAP_COMPACT: f32 = 18.0;

/// Wordmark breathing gap for the current layout density.
pub fn wordmark_gap(compact: bool) -> f32 {
    if compact {
        WORDMARK_GAP_COMPACT
    } else {
        WORDMARK_GAP_WIDE
    }
}

/// Fixed font size of the workspace-tab close glyph.
pub const CLOSE_GLYPH_SIZE: f32 = 14.0;

/// How far the workspace-tab stroke sits below `BG_TAB_SELECTED`.
///
/// Twelve is the same strength as the previous lighter step, in the darker
/// direction. The selected fill is (27, 35, 31), so this does not clamp to black.
pub const WORKSPACE_TAB_STROKE_DARKEN: u8 = 12;

/// Alpha of the selected workspace-tab stroke.
///
/// 128 keeps the previous strength: a partial mark, not an opaque outline.
pub const WORKSPACE_TAB_STROKE_ALPHA: u8 = 128;

/// Faint 1px inside stroke painted only on the selected workspace tab.
pub fn workspace_tab_stroke() -> Stroke {
    let [r, g, b, _] = BG_TAB_SELECTED.to_srgba_unmultiplied();
    Stroke::new(
        1.0,
        Color32::from_rgba_unmultiplied(
            r.saturating_sub(WORKSPACE_TAB_STROKE_DARKEN),
            g.saturating_sub(WORKSPACE_TAB_STROKE_DARKEN),
            b.saturating_sub(WORKSPACE_TAB_STROKE_DARKEN),
            WORKSPACE_TAB_STROKE_ALPHA,
        ),
    )
}

/// Explorer splitter fade duration in seconds.
pub const SPLITTER_FADE_TIME: f32 = 0.14;
/// Peak hover opacity of the splitter capsule.
pub const SPLITTER_HOVER_OPACITY: f32 = 0.55;
/// Peak drag opacity of the accent splitter capsule.
pub const SPLITTER_DRAG_OPACITY: f32 = 0.70;
/// Splitter pointer hit width, centered on the pane gap.
///
/// The 4px gap plus the 1px border of each adjacent card: wide enough to grab,
/// and it never reaches card content such as the terminal scrollback bar, the
/// preview scrollbar or explorer rows. egui's interact radius still grows the
/// target when no other widget is under the pointer.
pub const SPLITTER_HIT_WIDTH: f32 = 6.0;
/// Size of the hover/drag capsule painted in the pane gap.
pub const SPLITTER_CAPSULE_SIZE: egui::Vec2 = egui::vec2(2.0, 32.0);

/// Splitter opacity after `progress` of the fade.
pub fn splitter_opacity(progress: f32, dragged: bool) -> f32 {
    let peak = if dragged {
        SPLITTER_DRAG_OPACITY
    } else {
        SPLITTER_HOVER_OPACITY
    };
    progress.clamp(0.0, 1.0) * peak
}

/// Splitter tone: muted control boundary while hovering, green accent while dragging.
pub fn splitter_tone(dragged: bool) -> Color32 {
    if dragged {
        ACCENT
    } else {
        BORDER_CONTROL
    }
}

/// Splitter capsule fill with the fade opacity baked in.
pub fn splitter_capsule_color(progress: f32, dragged: bool) -> Color32 {
    splitter_tone(dragged).gamma_multiply(splitter_opacity(progress, dragged))
}

/// The splitter capsule centered on `center`, the middle of the pane gap.
pub fn splitter_capsule_rect(center: egui::Pos2) -> egui::Rect {
    egui::Rect::from_center_size(center, SPLITTER_CAPSULE_SIZE)
}

/// The two-tone `MADE` wordmark: accent initial, primary remainder.
pub fn wordmark_job() -> LayoutJob {
    let mut primary = TextFormat {
        font_id: FontId::monospace(WORDMARK_SIZE),
        color: TEXT_PRIMARY,
        extra_letter_spacing: WORDMARK_SPACING,
        ..Default::default()
    };
    let mut accent = primary.clone();
    accent.color = ACCENT;
    let mut job = LayoutJob::default();
    job.append("M", 0.0, accent);
    job.append("ADE", 0.0, std::mem::take(&mut primary));
    job
}

/// Wordmark galley from egui's galley cache.
///
/// Galleys hold UVs into the font atlas, so the layout is not cached here:
/// egui's cache is keyed by pixels-per-point and cleared whenever the atlas
/// is rebuilt (text-option change or atlas full), which a manual cache misses.
pub fn wordmark_galley(ui: &Ui) -> Arc<egui::Galley> {
    ui.painter().layout_job(wordmark_job())
}

/// Width of the cached wordmark without painting it.
pub fn wordmark_width(ui: &Ui) -> f32 {
    wordmark_galley(ui).size().x
}

/// Stable id for the wordmark hover target.
pub fn wordmark_id() -> egui::Id {
    egui::Id::unique("made-wordmark")
}

/// Paint the two-tone wordmark and expose its expansion tooltip.
pub fn wordmark(ui: &mut Ui) -> egui::Response {
    let galley = wordmark_galley(ui);
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    ui.painter().galley(rect.min, galley, TEXT_PRIMARY);
    ui.interact(rect, wordmark_id(), egui::Sense::hover())
        .on_hover_text(WORDMARK_TOOLTIP)
}

/// Paint the cached two-tone wordmark without interaction.
///
/// Used by the About card, which cannot reuse [`wordmark_id`] while the header
/// trigger owns it.
pub fn wordmark_brand(ui: &mut Ui) -> egui::Rect {
    let galley = wordmark_galley(ui);
    let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
    ui.painter().galley(rect.min, galley, TEXT_PRIMARY);
    rect
}

/// Union of the painted glyph bitmaps of `galley`, relative to its origin.
///
/// Unlike the galley size, this excludes the trailing letter spacing and the
/// space above the cap height.
pub fn wordmark_ink_rect(galley: &egui::Galley) -> egui::Rect {
    let mut ink = egui::Rect::NOTHING;
    for placed in &galley.rows {
        for glyph in &placed.row.glyphs {
            if glyph.uv_rect.is_nothing() {
                continue;
            }
            let min = placed.pos + glyph.pos.to_vec2() + glyph.uv_rect.offset;
            ink = ink.union(egui::Rect::from_min_size(min, glyph.uv_rect.size));
        }
    }
    ink
}

/// Center of the update dot for the wordmark's painted `ink` rect: a
/// superscript badge [`UPDATE_DOT_INK_GAP`] past the last glyph, centered on
/// the cap-height top. It may extend into the wordmark-to-icon gap but never
/// overlaps the letters.
pub fn update_dot_center(ink: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        ink.right() + UPDATE_DOT_INK_GAP + UPDATE_DOT_RADIUS,
        ink.top(),
    )
}

/// Paint the two-tone wordmark as the header About trigger.
///
/// The trigger keeps the cached two-tone paint, paints no fill, owns the icon
/// actions' minimum square target, exposes [`WORDMARK_ABOUT_TOOLTIP`] as both
/// its tooltip and accessibility name, and reports pointer or Enter/Space
/// activation. The caller gates the toggle on an active workspace.
///
/// With `update_ready`, one app-drawn accent dot is painted as a superscript
/// badge (see [`update_dot_center`]) and the name becomes
/// [`WORDMARK_ABOUT_UPDATE_TOOLTIP`]; the target size is unchanged.
pub fn wordmark_about_action(
    ui: &mut Ui,
    height: f32,
    gap: Color32,
    update_ready: bool,
) -> ActionResponse {
    let galley = wordmark_galley(ui);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(galley.size().x.max(24.0), icon_action_extent(height)),
        egui::Sense::hover(),
    );
    let mut response = ui.interact(rect, wordmark_id(), egui::Sense::click());
    let origin = egui::pos2(
        rect.center().x - galley.size().x / 2.0,
        rect.center().y - galley.size().y * 0.5,
    );
    let ink = wordmark_ink_rect(&galley).translate(origin.to_vec2());
    ui.painter().galley(origin, galley, TEXT_PRIMARY);
    if update_ready {
        ui.painter()
            .circle_filled(update_dot_center(ink), UPDATE_DOT_RADIUS, ACCENT);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = response.clicked() || keyboard;
    let name = if update_ready {
        WORDMARK_ABOUT_UPDATE_TOOLTIP
    } else {
        WORDMARK_ABOUT_TOOLTIP
    };
    response = response.on_hover_text(name);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    ActionResponse {
        response,
        activated,
    }
}

/// Normal body text.
pub fn body(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(FontId::proportional(BODY_SIZE))
        .color(TEXT_SECONDARY)
}

/// Smaller detail text at the minimum permitted size.
pub fn micro(text: impl Into<String>) -> RichText {
    RichText::new(text)
        .font(FontId::proportional(META_SIZE))
        .color(TEXT_TERTIARY)
}

/// Monospaced path/value text.
pub fn mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text)
        .font(FontId::monospace(size))
        .color(color)
}

/// A section label (`EXPLORER`, `PREVIEW`, …) with the contract's tracking.
pub fn section_label(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(section_job(text)));
}

/// Layout job for a section label.
pub fn section_job(text: &str) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::proportional(SECTION_SIZE),
        TEXT_TERTIARY,
    );
    if let Some(section) = job.sections.first_mut() {
        section.format.extra_letter_spacing = 0.6;
    }
    job
}

/// Build a single-line job that ellipsizes at `max_width`.
pub fn ellipsized_job(
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap.max_width = max_width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job
}

/// Paint ellipsized text, returning the galley so callers can use it for hit
/// areas or accessibility labels.
pub fn paint_ellipsized(
    painter: &egui::Painter,
    pos: egui::Pos2,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let job = ellipsized_job(text, font, color, max_width);
    let galley = painter.layout_job(job);
    painter.galley(pos, galley.clone(), color);
    galley
}

/// Paint ellipsized text vertically centered on `center_y`.
///
/// Returns the laid-out galley so callers can align app-drawn markers to the
/// same optical center.
pub fn paint_ellipsized_centered(
    painter: &egui::Painter,
    left: f32,
    center_y: f32,
    text: impl Into<String>,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let job = ellipsized_job(text, font, color, max_width);
    let galley = painter.layout_job(job);
    let top = center_y - galley.size().y / 2.0;
    painter.galley(egui::pos2(left, top), galley.clone(), color);
    galley
}

/// Stroke width of the thin disclosure chevron.
pub const DISCLOSURE_STROKE: f32 = 1.25;

/// The thin disclosure chevron: an open polyline about 8px tall and 4px deep
/// with round caps, pointing right when collapsed and down when expanded,
/// centered on `center`. Callers pass `TEXT_TERTIARY` at rest and
/// `TEXT_SECONDARY` on hovered or selected rows.
pub fn disclosure_shapes(center: egui::Pos2, expanded: bool, color: Color32) -> Vec<egui::Shape> {
    let offsets = if expanded {
        [(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]
    } else {
        [(-2.0, -4.0), (2.0, 0.0), (-2.0, 4.0)]
    };
    let points: Vec<egui::Pos2> = offsets
        .iter()
        .map(|(x, y)| center + egui::vec2(*x, *y))
        .collect();
    let cap = DISCLOSURE_STROKE / 2.0;
    vec![
        egui::Shape::Path(egui::epaint::PathShape::line(
            points.clone(),
            Stroke::new(DISCLOSURE_STROKE, color),
        )),
        egui::Shape::circle_filled(points[0], cap, color),
        egui::Shape::circle_filled(points[2], cap, color),
    ]
}

/// Paint the thin app-drawn directory disclosure chevron.
pub fn paint_disclosure(
    painter: &egui::Painter,
    center: egui::Pos2,
    expanded: bool,
    color: Color32,
) {
    painter.extend(disclosure_shapes(center, expanded, color));
}

/// Connection-state glyph of an SSH host button. Each state has its own
/// shape so the state never relies on color alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostStatusGlyph {
    /// Hollow ring.
    NotConnected,
    /// Ring with a center dot.
    Connecting,
    /// Filled dot.
    Connected,
    /// Filled diamond.
    ApprovalNeeded,
    /// Short bar.
    Cancelled,
    /// Filled triangle.
    Failed,
}

/// Shapes of a host status glyph, about 7px across, on a small disc of
/// `backdrop` so it reads over the host icon it badges.
pub fn host_status_shapes(
    center: egui::Pos2,
    status: HostStatusGlyph,
    backdrop: Color32,
) -> Vec<egui::Shape> {
    let point = |x: f32, y: f32| center + egui::vec2(x, y);
    let mut shapes = vec![egui::Shape::circle_filled(center, 5.5, backdrop)];
    match status {
        HostStatusGlyph::NotConnected => {
            shapes.push(egui::Shape::circle_stroke(
                center,
                2.5,
                Stroke::new(1.25, TEXT_TERTIARY),
            ));
        }
        HostStatusGlyph::Connecting => {
            shapes.push(egui::Shape::circle_stroke(
                center,
                2.75,
                Stroke::new(1.0, INFO),
            ));
            shapes.push(egui::Shape::circle_filled(center, 1.0, INFO));
        }
        HostStatusGlyph::Connected => {
            shapes.push(egui::Shape::circle_filled(center, 3.0, SUCCESS));
        }
        HostStatusGlyph::ApprovalNeeded => {
            shapes.push(egui::Shape::convex_polygon(
                vec![
                    point(0.0, -3.5),
                    point(3.5, 0.0),
                    point(0.0, 3.5),
                    point(-3.5, 0.0),
                ],
                WARNING,
                Stroke::NONE,
            ));
        }
        HostStatusGlyph::Cancelled => {
            shapes.push(egui::Shape::rect_filled(
                egui::Rect::from_center_size(center, egui::vec2(6.0, 2.0)),
                CornerRadius::same(1),
                TEXT_TERTIARY,
            ));
        }
        HostStatusGlyph::Failed => {
            shapes.push(egui::Shape::convex_polygon(
                vec![point(0.0, -3.3), point(3.4, 2.7), point(-3.4, 2.7)],
                ERROR,
                Stroke::NONE,
            ));
        }
    }
    shapes
}

/// Radius of the cutout disc behind an SSH tab badge.
pub const SSH_TAB_BADGE_RADIUS: f32 = 6.0;

/// Shapes of the SSH host badge of a workspace tab: a 9px server glyph (the
/// host bar's SSH icon shape) while the transport is connected, else the host
/// bar's state shape, on a cutout disc of `cutout` so it reads over any icon.
pub fn ssh_tab_badge_shapes(
    center: egui::Pos2,
    status: Option<HostStatusGlyph>,
    cutout: Color32,
    color: Color32,
) -> Vec<egui::Shape> {
    if let Some(status) = status {
        let mut shapes = host_status_shapes(center, status, cutout);
        if let Some(egui::Shape::Circle(disc)) = shapes.first_mut() {
            disc.radius = SSH_TAB_BADGE_RADIUS;
        }
        return shapes;
    }
    let point = |x: f32, y: f32| center + egui::vec2(x, y);
    let stroke = Stroke::new(1.0, color);
    let mut shapes = vec![
        egui::Shape::circle_filled(center, SSH_TAB_BADGE_RADIUS, cutout),
        egui::Shape::rect_stroke(
            egui::Rect::from_center_size(center, egui::vec2(9.0, 7.5)),
            CornerRadius::same(1),
            stroke,
            StrokeKind::Middle,
        ),
    ];
    for y in [-1.6, 1.6] {
        shapes.push(egui::Shape::circle_filled(point(-2.4, y), 0.65, color));
        shapes.push(egui::Shape::line_segment(
            [point(-1.1, y), point(3.0, y)],
            stroke,
        ));
    }
    shapes
}

/// Shapes of the git badge of a diff's tab: a small source-control glyph, on
/// the same cutout disc as the SSH badge so it reads over any file icon. It is
/// 8.4px tall: above an SSH badge no more fits in a hovered member icon.
pub fn git_tab_badge_shapes(
    center: egui::Pos2,
    cutout: Color32,
    color: Color32,
) -> Vec<egui::Shape> {
    let point = |x: f32, y: f32| center + egui::vec2(x, y);
    let stroke = Stroke::new(1.0, color);
    let ring = |x: f32, y: f32| egui::Shape::circle_stroke(point(x, y), 0.8, stroke);
    vec![
        egui::Shape::circle_filled(center, SSH_TAB_BADGE_RADIUS, cutout),
        egui::Shape::line_segment([point(-2.0, -1.1), point(-2.0, 1.1)], stroke),
        egui::Shape::line(
            vec![point(-2.0, 0.4), point(0.8, 0.3), point(1.6, -0.3)],
            stroke,
        ),
        ring(-2.0, -2.4),
        ring(-2.0, 2.4),
        ring(2.3, -1.4),
    ]
}

// ── Geometry ────────────────────────────────────────────────────────────────

/// Narrowest usable full-height explorer card.
pub const EXPLORER_MIN_WIDTH: f32 = 200.0;

/// Wide-layout default explorer card width.
pub const EXPLORER_DEFAULT_WIDTH_WIDE: f32 = 360.0;

/// Compact-layout default explorer card width.
pub const EXPLORER_DEFAULT_WIDTH_COMPACT: f32 = 288.0;

/// Pre-2026-10-27 wide default retained for stored-width migration.
pub const EXPLORER_LEGACY_DEFAULT_WIDTH: f32 = 440.0;

/// Interim Phase 12 wide default retained for stored-width migration.
pub const EXPLORER_INTERIM_DEFAULT_WIDTH: f32 = 400.0;

/// Responsive layout metrics from the design contract.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub compact: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub gutter: f32,
    pub gap: f32,
    /// Gap between the left surface and the explorer card.
    pub pane_gap: f32,
    pub top_height: f32,
    pub card_radius: u8,
    pub card_header_height: f32,
    pub header_padding_x: f32,
    pub content_padding: f32,
    pub tab_height: f32,
    pub button_height: f32,
    pub primary_height: f32,
    pub status_pill_height: f32,
    pub right_card_width: f32,
    pub hide_preview_meta: bool,
    pub title_chars: usize,
    pub compact_title_chars: usize,
    pub root_name_chars: usize,
}

impl Layout {
    /// Derive all metrics from the native window size.
    pub fn for_window(width: f32, height: f32) -> Self {
        let compact = width < 900.0;
        let gutter = 4.0;
        let content_width = (width - 2.0 * gutter).max(1.0);
        let right_card_width = if width >= 1100.0 {
            EXPLORER_DEFAULT_WIDTH_WIDE
        } else if width >= 900.0 {
            (content_width * 0.35)
                .clamp(EXPLORER_DEFAULT_WIDTH_COMPACT, EXPLORER_DEFAULT_WIDTH_WIDE)
        } else {
            EXPLORER_DEFAULT_WIDTH_COMPACT
        };
        let narrow_right = right_card_width < 360.0;
        Self {
            compact,
            window_width: width,
            window_height: height,
            gutter,
            gap: if compact { 6.0 } else { 8.0 },
            pane_gap: 4.0,
            top_height: if compact { 24.0 } else { 26.0 },
            card_radius: if compact { 8 } else { 10 },
            card_header_height: if compact { 30.0 } else { 34.0 },
            header_padding_x: if compact { 10.0 } else { 12.0 },
            content_padding: if compact { 10.0 } else { 12.0 },
            tab_height: if compact { 24.0 } else { 26.0 },
            button_height: if compact { 24.0 } else { 26.0 },
            primary_height: if compact { 26.0 } else { 28.0 },
            status_pill_height: if compact { 18.0 } else { 20.0 },
            right_card_width,
            hide_preview_meta: height < 600.0,
            title_chars: 28,
            compact_title_chars: 18,
            root_name_chars: if narrow_right { 14 } else { 28 },
        }
    }

    /// Content width inside the root gutter.
    pub fn content_width(&self) -> f32 {
        (self.window_width - 2.0 * self.gutter).max(1.0)
    }

    /// Top edge of the floating workspace header, which is vertically
    /// centered in the header band above the cards (6/5 above and below).
    pub fn header_top(&self) -> f32 {
        (self.content_top() - self.top_height) / 2.0
    }

    /// Top edge of the main content cards: the header band is one gutter, the
    /// strip and one pane gap tall (38/34).
    pub fn content_top(&self) -> f32 {
        self.gutter + self.top_height + self.gap
    }

    /// Toast inset from the bottom-right corner. There is no status bar.
    pub fn toast_bottom_offset(&self) -> f32 {
        -self.gutter
    }

    /// Default full-height explorer card width for this window.
    pub fn explorer_default_width(&self) -> f32 {
        self.right_card_width
    }

    /// Smallest left surface that still fits a terminal grid and preview header.
    pub fn min_left_width(&self) -> f32 {
        if self.compact {
            300.0
        } else {
            360.0
        }
    }

    /// Largest explorer width that leaves a usable left surface.
    pub fn explorer_max_width(&self, available_width: f32) -> f32 {
        (available_width - self.pane_gap - self.min_left_width()).max(EXPLORER_MIN_WIDTH)
    }

    /// Apply compact defaults and viewport bounds to a stored explorer width.
    ///
    /// `440` is the pre-2026-10-27 wide default, `400` is the interim Phase 12
    /// default, and `360` is the current constructor default. All three mean
    /// the splitter has not been dragged, so they resolve to the responsive
    /// default (360 wide, 35% at mid widths, 288 compact). Other stored widths
    /// are deliberate and only clamp.
    pub fn explorer_width(&self, stored: f32, available_width: f32) -> f32 {
        let stored = if (stored - EXPLORER_LEGACY_DEFAULT_WIDTH).abs() < 0.5
            || (stored - EXPLORER_INTERIM_DEFAULT_WIDTH).abs() < 0.5
            || (stored - EXPLORER_DEFAULT_WIDTH_WIDE).abs() < 0.5
        {
            self.explorer_default_width()
        } else {
            stored
        };
        stored.clamp(EXPLORER_MIN_WIDTH, self.explorer_max_width(available_width))
    }
}

/// Root gutter for a window width.
pub fn gutter(width: f32) -> f32 {
    Layout::for_window(width, 0.0).gutter
}

// ── Frames and painting ─────────────────────────────────────────────────────

/// Opaque card frame with a one-pixel decorative border and no shadow.
pub fn card_frame(layout: &Layout) -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(layout.card_radius))
}

/// Terminal card fill: glass on the primary screen, opaque for TUIs that use
/// the VT alternate screen. This is the sole primary-screen glass layer.
pub fn terminal_surface(alternate_screen: bool) -> Color32 {
    if alternate_screen {
        BG_TERMINAL
    } else {
        BG_TERMINAL_GLASS
    }
}

/// The fill of a chat's card. It is the only glass there: what stands on it is
/// opaque or a light tint.
pub fn chat_surface(native_backdrop_applied: bool) -> Color32 {
    if native_backdrop_applied {
        BG_CHAT_GLASS_NATIVE
    } else {
        BG_CHAT_GLASS
    }
}

/// Terminal card frame. The terminal body is inset so its square grid fill
/// never reaches the rounded outer corners.
pub fn terminal_frame(layout: &Layout, alternate_screen: bool) -> Frame {
    Frame::new()
        .fill(terminal_surface(alternate_screen))
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(layout.card_radius))
}

/// Floating diagnostics frame.
pub fn floating_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .shadow(SHADOW_FLOAT)
}

/// Where [`track_focus_visible`] keeps its state in the context's temp data.
fn focus_visible_id() -> egui::Id {
    egui::Id::unique("made-focus-visible")
}

/// What [`track_focus_visible`] remembers between frames.
#[derive(Clone, Copy, Default)]
struct FocusVisible {
    /// Focus rings are painted.
    visible: bool,
    /// Frames left in which a focus change counts as made by a navigation key.
    nav_frames: u8,
    /// The widget that had focus last frame.
    last: Option<egui::Id>,
}

/// Decide, once per frame before any widget, whether focus rings are shown.
///
/// Like the web's `:focus-visible`: a ring shows only on a widget that got
/// focus from Tab, Shift+Tab or an arrow key. Focus that the app sets (a
/// dialog or form opening) or that a click gives shows none, and a pointer
/// press hides the ring until the keyboard moves focus again.
pub fn track_focus_visible(ctx: &egui::Context) {
    let (nav, pointer) = ctx.input(|input| {
        let nav = input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Tab
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight,
                    pressed: true,
                    ..
                }
            )
        });
        (nav, input.pointer.any_pressed())
    });
    let focused = ctx.memory(egui::Memory::focused);
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<FocusVisible>(focus_visible_id());
        if nav {
            // egui moves Tab focus at the end of the frame, so the change
            // shows up one frame after the key.
            state.nav_frames = 2;
        }
        if state.last != focused {
            state.visible = state.nav_frames > 0 && focused.is_some();
            state.last = focused;
        }
        if pointer {
            state.visible = false;
        }
        state.nav_frames = state.nav_frames.saturating_sub(1);
    });
}

/// Count the next focus change as one the keyboard made, and show focus
/// rings now: for focus that code moves in answer to a key egui does not
/// count, or that a test gives as if by the keyboard.
pub fn note_keyboard_focus(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        let state = data.get_temp_mut_or_default::<FocusVisible>(focus_visible_id());
        state.visible = true;
        state.nav_frames = 2;
    });
}

/// Whether focus rings are shown this frame; see [`track_focus_visible`].
pub fn focus_visible(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<FocusVisible>(focus_visible_id())
            .is_some_and(|state| state.visible)
    })
}

/// Paint the standard two-stage focus ring, only while focus rings are shown.
pub fn paint_focus_ring(ui: &Ui, rect: egui::Rect, radius: impl Into<CornerRadius>, gap: Color32) {
    if !focus_visible(ui.ctx()) {
        return;
    }
    let radius = radius.into();
    let painter = ui.painter();
    painter.rect_stroke(
        rect.expand(1.0),
        radius,
        Stroke::new(2.0, gap),
        StrokeKind::Outside,
    );
    painter.rect_stroke(
        rect.expand(3.0),
        radius,
        Stroke::new(1.5, FOCUS),
        StrokeKind::Outside,
    );
}

/// Paint a 1.5px focus ring inside a clipped custom row, only while focus
/// rings are shown.
pub fn paint_inside_focus_ring(
    painter: &egui::Painter,
    rect: egui::Rect,
    radius: impl Into<CornerRadius>,
) {
    if !focus_visible(painter.ctx()) {
        return;
    }
    painter.rect_stroke(
        rect.shrink(1.0),
        radius,
        Stroke::new(1.5, FOCUS),
        StrokeKind::Inside,
    );
}

/// Draw an opaque card fill with the standard border.
pub fn paint_card(painter: &egui::Painter, rect: egui::Rect, layout: &Layout, fill: Color32) {
    painter.rect(
        rect,
        CornerRadius::same(layout.card_radius),
        fill,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
}

/// Repaint a card border above the header fill. Card headers are painted after
/// the card fill and would otherwise cover the top one-pixel border.
pub fn paint_card_border(ui: &Ui, rect: egui::Rect, layout: &Layout) {
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(layout.card_radius),
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
}

/// Explorer card fill: native tint when the backdrop is actually applied,
/// otherwise the darker fallback glass.
pub fn explorer_card_glass(native_backdrop_applied: bool) -> Color32 {
    if native_backdrop_applied {
        BG_CARD_GLASS_NATIVE
    } else {
        BG_CARD_GLASS
    }
}

/// Explorer header fill: native tint when the backdrop is actually applied,
/// otherwise the darker fallback glass.
pub fn explorer_header_glass(native_backdrop_applied: bool) -> Color32 {
    if native_backdrop_applied {
        BG_HEADER_GLASS_NATIVE
    } else {
        BG_HEADER_GLASS
    }
}

/// The card's soft shadow: its own width and radius, extended 2px below the
/// bottom edge, so it never shows past the side or corner curves.
fn glass_shadow_rect(rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_max(rect.min, rect.max + egui::vec2(0.0, 2.0))
}

/// In-app frosted fill for the full-height Explorer card.
///
/// Preview and picker cards stay opaque; the terminal card has its own conditional fill. Only the
/// Explorer surface uses this glass fill.
pub fn paint_glass_card(
    painter: &egui::Painter,
    rect: egui::Rect,
    layout: &Layout,
    native_backdrop_applied: bool,
) {
    let fill = explorer_card_glass(native_backdrop_applied);
    painter.rect_filled(
        glass_shadow_rect(rect),
        CornerRadius::same(layout.card_radius),
        GLASS_SHADOW,
    );
    painter.rect(
        rect,
        CornerRadius::same(layout.card_radius),
        fill,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
}

/// Paint the Explorer header with the glass tone.
pub fn paint_glass_card_header(
    ui: &Ui,
    rect: egui::Rect,
    layout: &Layout,
    native_backdrop_applied: bool,
) {
    let radius = CornerRadius {
        nw: layout.card_radius.saturating_sub(1),
        ne: layout.card_radius.saturating_sub(1),
        sw: 0,
        se: 0,
    };
    let fill = explorer_header_glass(native_backdrop_applied);
    // Inset from the sides and one radius step tighter than the card, so this
    // second translucent layer stays under the border's curve at the top
    // corners instead of doubling the card fill's anti-aliased fringe.
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(rect.left() + 0.5, rect.top()),
            egui::pos2(rect.right() - 0.5, rect.bottom()),
        ),
        radius,
        fill,
    );
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.bottom() - 0.5),
            egui::pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, BORDER_HEADER),
    );
}

/// Standard ghost button.
pub fn ghost_button(ui: &mut Ui, label: &str, selected: bool, height: f32) -> egui::Response {
    ghost_button_with(ui, label, selected, height, true)
}

/// Ghost button with an explicit enabled state.
pub fn ghost_button_with(
    ui: &mut Ui,
    label: &str,
    selected: bool,
    height: f32,
    enabled: bool,
) -> egui::Response {
    let font = FontId::proportional(11.5);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), TEXT_TERTIARY)
        .size()
        .x;
    let width = (text_width + 16.0).max(28.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, height.max(24.0)), egui::Sense::hover());
    let hovered = ui.rect_contains_pointer(rect);
    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if selected {
        BG_SELECTED
    } else if hovered {
        BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let color = if !enabled {
        TEXT_DISABLED
    } else if selected || hovered {
        TEXT_PRIMARY
    } else {
        TEXT_TERTIARY
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let mut builder = UiBuilder::new()
        .max_rect(rect)
        .layout(egui::Layout::centered_and_justified(
            egui::Direction::TopDown,
        ));
    if !enabled {
        builder = builder.disabled();
    }
    let mut child = ui.new_child(builder);
    let response = child.add(
        egui::Button::new(RichText::new(label).font(font).color(color))
            .frame(false)
            .min_size(rect.size()),
    );
    if enabled && response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), BG_CHROME);
    }
    response
}

/// Font of the labels of a segmented control in a thin row: the smallest size
/// the theme already uses (the read-only pill and the Explorer's rail text).
pub const SEGMENT_FONT: f32 = 10.0;
/// Painted height of that control's outline; its targets are the whole row.
pub const SEGMENT_BOX_HEIGHT: f32 = 16.0;
const SEGMENT_RADIUS: u8 = 5;
const SEGMENT_PAD_X: f32 = 10.0;

/// What a segmented control in a thin row reports for a frame.
#[derive(Debug, Clone, Copy)]
pub struct SegmentedOutcome {
    /// The segment the user activated by pointer or keyboard.
    pub clicked: Option<usize>,
    /// The left edge of the control, where the row's other content must end.
    pub left: f32,
}

/// One outlined rounded box with its segments side by side and a thin divider
/// at each boundary, ending at `right` and centered in `row`. The painted box
/// is [`SEGMENT_BOX_HEIGHT`] high; every segment's target is the whole height
/// of `row` and at least 24px wide. The outline and dividers are
/// `BORDER_CONTROL`, because `BORDER` is never the sole boundary of a control.
/// The selected segment has a brighter label and a `BG_SELECTED` fill clipped
/// to its side of the box; hover is that fill at half strength; the focus ring
/// is drawn inside the outline. A single label draws no divider. Enter and
/// Space activate the focused segment through egui's own click handling.
pub fn row_segmented(
    ui: &mut Ui,
    row: egui::Rect,
    right: f32,
    ids: &[egui::Id],
    labels: &[&str],
    selected: usize,
) -> SegmentedOutcome {
    let font = FontId::proportional(SEGMENT_FONT);
    let widths: Vec<f32> = labels
        .iter()
        .map(|label| {
            let text = ui
                .painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), TEXT_TERTIARY)
                .size()
                .x;
            (text + 2.0 * SEGMENT_PAD_X).max(24.0)
        })
        .collect();
    let total: f32 = widths.iter().sum();
    let left = (right - total).max(row.left());
    let box_rect = egui::Rect::from_center_size(
        egui::pos2(left + total / 2.0, row.center().y),
        egui::vec2(total, SEGMENT_BOX_HEIGHT.min(row.height())),
    );
    let radius = CornerRadius::same(SEGMENT_RADIUS);
    let mut x = left;
    let mut clicked = None;
    let mut segments = Vec::new();
    for (index, width) in widths.iter().enumerate() {
        let rect =
            egui::Rect::from_min_size(egui::pos2(x, row.top()), egui::vec2(*width, row.height()));
        x += width;
        let response = ui.interact(rect, ids[index], egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::Role::RadioButton,
                true,
                index == selected,
                labels[index],
            )
        });
        if response.clicked() {
            clicked = Some(index);
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        segments.push((rect, response));
    }
    for (index, (rect, response)) in segments.iter().enumerate() {
        let is_selected = index == selected;
        let fill = if is_selected {
            BG_SELECTED
        } else if response.hovered() {
            BG_SELECTED.gamma_multiply(0.5)
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            // The box's own rounded shape, kept to this segment's side of it.
            let painter = ui.painter();
            painter
                .with_clip_rect(rect.intersect(painter.clip_rect()))
                .rect_filled(box_rect, radius, fill);
        }
        let color = if is_selected {
            TEXT_PRIMARY
        } else if response.hovered() {
            TEXT_SECONDARY
        } else {
            TEXT_TERTIARY
        };
        let galley = ui
            .painter()
            .layout_no_wrap(labels[index].to_owned(), font.clone(), color);
        let center = egui::pos2(rect.center().x, box_rect.center().y);
        ui.painter()
            .galley(center - galley.size() / 2.0, galley, color);
    }
    ui.painter().rect_stroke(
        box_rect,
        radius,
        Stroke::new(1.0, BORDER_CONTROL),
        StrokeKind::Inside,
    );
    for (rect, _) in segments.iter().skip(1) {
        ui.painter().line_segment(
            [
                egui::pos2(rect.left(), box_rect.top() + 0.5),
                egui::pos2(rect.left(), box_rect.bottom() - 0.5),
            ],
            Stroke::new(1.0, BORDER_CONTROL),
        );
    }
    for (rect, response) in &segments {
        if response.has_focus() && focus_visible(ui.ctx()) {
            let ring = egui::Rect::from_min_max(
                egui::pos2(rect.left(), box_rect.top()),
                egui::pos2(rect.right(), box_rect.bottom()),
            )
            .shrink(1.0);
            ui.painter().rect_stroke(
                ring,
                CornerRadius::same(SEGMENT_RADIUS - 1),
                Stroke::new(1.5, FOCUS),
                StrokeKind::Inside,
            );
        }
    }
    SegmentedOutcome { clicked, left }
}

/// Result of a custom-painted action control with a stable egui id.
#[derive(Debug, Clone)]
pub struct ActionResponse {
    /// Pointer/focus interaction response.
    pub response: egui::Response,
    /// Whether the control was activated by pointer or keyboard this frame.
    pub activated: bool,
}

// ── Icon-only actions ───────────────────────────────────────────────────────

/// Monochrome app-drawn glyphs for header actions and new-tab menu rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconGlyph {
    /// Circle with a meridian and an equator: the tab's browser.
    Globe,
    Power,
    OpenExternal,
    /// Arrow left: the previous page.
    Back,
    /// Arrow right: the next page.
    Forward,
    /// Terminal prompt beside an empty pane: browser and terminal side by side.
    SplitTerminal,
    /// Speech bubble beside an empty pane: browser and chat side by side.
    SplitChat,
    /// One empty pane: the browser over the whole area.
    FullPane,
    /// A phone and a screen: the size of a page.
    PageSize,
    /// A disc, half of it filled: a dark or light page.
    Contrast,
    /// Head and shoulders: the browser as one that a person uses.
    Person,
    /// Simple app-drawn plus: open another workspace.
    Plus,
    /// Outlined panel with a right column: show/hide the explorer.
    PanelRight,
    /// Small X: dismiss the picker or a chrome surface.
    Close,
    /// Small terminal window with a prompt chevron.
    Terminal,
    /// Branch with three nodes: read-only source control.
    SourceControl,
    /// Two offset rounded sheets: the file tree, beside source control.
    Folders,
    /// Forked chevrons: linked-worktree mark in the REPOS header.
    LinkedWorktree,
    /// Two-bay rack: an SSH host on the Open workspace host bar. Not a key.
    Servers,
    /// Monitor on a stand: the Local host on the Open workspace host bar.
    Computer,
    /// Git repository indicator beside the Open workspace launch path.
    GitRepository,
    /// Arrow up: go to the parent folder.
    Up,
    /// Circular arrow: re-read the folder tree.
    Refresh,
    /// Floppy disk outline: save the current document.
    Save,
    /// Speech bubble with a pencil: mark what is wrong on the page.
    Annotate,
    /// Two speech bubbles: the chat of an agent tab.
    Chat,
    /// Two overlapping rounded sheets: copy text to the clipboard.
    Copy,
    /// Panel with lines of text: the diff in one column.
    DiffUnified,
    /// Panel split in two columns: the diff side by side.
    DiffSideBySide,
    /// Sheet with a folded corner: open the file itself.
    OpenFile,
    /// Downward chevron: open the list of the tabs the strip has no room for.
    ChevronDown,
    /// Three dots: the `Host actions` menu of an SSH host.
    More,
    /// Bin with a lid: delete the row it sits on.
    Trash,
    /// Tick: confirm, or mark the current choice.
    Check,
    /// Curved arrow: undo the changes of one row of the git view.
    Undo,
    /// Curved arrow over lines: undo every change of the git view.
    UndoAll,
    /// Horizontal bar: minimize the window.
    Minimize,
    /// Single square: maximize the window.
    Maximize,
    /// Two overlapping squares: restore a maximized window.
    Restore,
    /// Magnifier: a field that filters a list.
    Search,
    /// Small branch with three nodes, for a quiet line of text.
    Branch,
    /// Triangle with a mark: part of a list could not be read.
    Warning,
}

/// Line icons of the chat. Unlike an [`IconGlyph`] they are drawn at the size
/// that is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineIcon {
    /// A prompt without a window around it.
    Prompt,
    Plus,
    Up,
    Back,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    Check,
    Close,
    Shield,
    Pen,
    /// Three lines with their marks: a plan or steps.
    List,
    Bolt,
    Spark,
    Slash,
    /// The head of a robot: a subagent.
    Agent,
    /// The same without its eyes, and those alone: open, half open and closed.
    AgentHead,
    EyesOpen,
    EyesHalf,
    EyesClosed,
    /// A speech bubble with a question mark.
    Ask,
    Clock,
    Globe,
    Warning,
    Layers,
    Search,
    /// Lines below each other: what waits.
    Queue,
    Brain,
    Copy,
    Plug,
    Image,
    File,
    Folder,
    /// Two arrows that lead apart: show it large.
    Expand,
    /// A box in space: a model of an unknown maker.
    Cube,
    /// Four squares: images and files beside each other.
    Grid,
    /// A speech bubble with lines: the place in the conversation.
    Place,
    /// An arrow that turns back.
    Undo,
    Branch,
}

/// A stroke of a [`LineIcon`], on a grid of 24 points.
enum Trace {
    Line(&'static [(f32, f32)]),
    Closed(&'static [(f32, f32)]),
    Curve([(f32, f32); 4]),
    Circle((f32, f32), f32),
    /// Left, top, right, bottom and the radius of its corners.
    Panel([f32; 4], f32),
    Dot((f32, f32)),
}

impl LineIcon {
    fn traces(self) -> &'static [Trace] {
        use Trace::{Circle, Closed, Curve, Dot, Line, Panel};
        match self {
            Self::Cube => &[
                Closed(&[
                    (12.0, 3.0),
                    (19.8, 7.5),
                    (19.8, 16.5),
                    (12.0, 21.0),
                    (4.2, 16.5),
                    (4.2, 7.5),
                ]),
                Line(&[(4.2, 7.5), (12.0, 12.0), (19.8, 7.5)]),
                Line(&[(12.0, 12.0), (12.0, 21.0)]),
            ],
            Self::Prompt => &[
                Line(&[(5.0, 8.0), (9.0, 12.0), (5.0, 16.0)]),
                Line(&[(12.0, 16.0), (19.0, 16.0)]),
            ],
            Self::Plus => &[
                Line(&[(12.0, 5.0), (12.0, 19.0)]),
                Line(&[(5.0, 12.0), (19.0, 12.0)]),
            ],
            Self::Up => &[
                Line(&[(12.0, 19.0), (12.0, 5.0)]),
                Line(&[(6.0, 11.0), (12.0, 5.0), (18.0, 11.0)]),
            ],
            Self::Back => &[
                Line(&[(19.0, 12.0), (5.0, 12.0)]),
                Line(&[(11.0, 6.0), (5.0, 12.0), (11.0, 18.0)]),
            ],
            Self::ChevronDown => &[Line(&[(7.0, 10.0), (12.0, 15.0), (17.0, 10.0)])],
            Self::ChevronUp => &[Line(&[(7.0, 14.0), (12.0, 9.0), (17.0, 14.0)])],
            Self::ChevronRight => &[Line(&[(10.0, 7.0), (15.0, 12.0), (10.0, 17.0)])],
            Self::Check => &[Line(&[(5.0, 12.5), (9.5, 17.0), (19.0, 7.5)])],
            Self::Close => &[
                Line(&[(6.0, 6.0), (18.0, 18.0)]),
                Line(&[(18.0, 6.0), (6.0, 18.0)]),
            ],
            Self::Shield => &[
                Line(&[
                    (5.0, 11.0),
                    (5.0, 6.0),
                    (12.0, 3.0),
                    (19.0, 6.0),
                    (19.0, 11.0),
                ]),
                Curve([(19.0, 11.0), (19.0, 16.0), (16.0, 19.0), (12.0, 21.0)]),
                Curve([(12.0, 21.0), (8.0, 19.0), (5.0, 16.0), (5.0, 11.0)]),
                Line(&[(12.0, 8.7), (12.0, 12.7)]),
                Dot((12.0, 15.8)),
            ],
            Self::Pen => &[
                Closed(&[
                    (4.0, 20.0),
                    (5.0, 16.0),
                    (16.0, 5.0),
                    (19.0, 8.0),
                    (8.0, 19.0),
                ]),
                Line(&[(14.0, 7.0), (17.0, 10.0)]),
            ],
            Self::List => &[
                Line(&[(5.0, 6.0), (7.0, 6.0)]),
                Line(&[(11.0, 6.0), (19.0, 6.0)]),
                Line(&[(5.0, 12.0), (7.0, 12.0)]),
                Line(&[(11.0, 12.0), (19.0, 12.0)]),
                Line(&[(5.0, 18.0), (7.0, 18.0)]),
                Line(&[(11.0, 18.0), (19.0, 18.0)]),
            ],
            Self::Bolt => &[Closed(&[
                (13.0, 3.0),
                (5.0, 14.0),
                (11.0, 14.0),
                (10.0, 21.0),
                (18.0, 10.0),
                (12.0, 10.0),
            ])],
            Self::Spark => &[Closed(&[
                (12.0, 4.0),
                (13.8, 10.2),
                (20.0, 12.0),
                (13.8, 13.8),
                (12.0, 20.0),
                (10.2, 13.8),
                (4.0, 12.0),
                (10.2, 10.2),
            ])],
            Self::Slash => &[Line(&[(15.0, 5.0), (9.0, 19.0)])],
            Self::Agent => &[
                Panel([5.0, 8.0, 19.0, 19.0], 3.5),
                Line(&[(12.0, 8.0), (12.0, 4.5)]),
                Line(&[(9.5, 12.6), (9.5, 14.6)]),
                Line(&[(14.5, 12.6), (14.5, 14.6)]),
            ],
            Self::AgentHead => &[
                Panel([5.0, 8.0, 19.0, 19.0], 3.5),
                Line(&[(12.0, 8.0), (12.0, 4.5)]),
            ],
            Self::EyesOpen => &[
                Line(&[(9.5, 11.8), (9.5, 15.2)]),
                Line(&[(14.5, 11.8), (14.5, 15.2)]),
            ],
            Self::EyesHalf => &[
                Line(&[(9.5, 13.2), (9.5, 14.6)]),
                Line(&[(14.5, 13.2), (14.5, 14.6)]),
            ],
            Self::EyesClosed => &[
                Line(&[(8.0, 14.0), (11.0, 14.0)]),
                Line(&[(13.0, 14.0), (16.0, 14.0)]),
            ],
            Self::Ask => &[
                Closed(&[
                    (5.0, 5.0),
                    (19.0, 5.0),
                    (19.0, 16.0),
                    (12.0, 16.0),
                    (8.0, 20.0),
                    (8.0, 16.0),
                    (5.0, 16.0),
                ]),
                Line(&[
                    (10.2, 9.2),
                    (10.5, 8.2),
                    (11.4, 7.5),
                    (12.6, 7.5),
                    (13.6, 8.2),
                    (13.9, 9.2),
                    (13.3, 10.5),
                    (12.3, 11.3),
                    (12.0, 12.3),
                ]),
                Dot((12.0, 14.0)),
            ],
            Self::Clock => &[
                Circle((12.0, 12.0), 8.0),
                Line(&[(12.0, 8.0), (12.0, 12.0), (15.0, 14.0)]),
            ],
            Self::Globe => &[
                Circle((12.0, 12.0), 8.0),
                Line(&[(4.0, 12.0), (20.0, 12.0)]),
                Curve([(12.0, 4.0), (17.0, 9.0), (17.0, 15.0), (12.0, 20.0)]),
                Curve([(12.0, 4.0), (7.0, 9.0), (7.0, 15.0), (12.0, 20.0)]),
            ],
            Self::Warning => &[
                Closed(&[(12.0, 4.0), (21.0, 20.0), (3.0, 20.0)]),
                Line(&[(12.0, 10.0), (12.0, 14.5)]),
                Dot((12.0, 17.2)),
            ],
            Self::Layers => &[
                Closed(&[(12.0, 4.0), (20.0, 8.0), (12.0, 12.0), (4.0, 8.0)]),
                Line(&[(4.0, 12.5), (12.0, 16.5), (20.0, 12.5)]),
            ],
            Self::Search => &[
                Circle((11.0, 11.0), 6.0),
                Line(&[(16.0, 16.0), (20.0, 20.0)]),
            ],
            Self::Queue => &[
                Line(&[(5.0, 7.0), (19.0, 7.0)]),
                Line(&[(5.0, 12.0), (19.0, 12.0)]),
                Line(&[(5.0, 17.0), (13.0, 17.0)]),
            ],
            Self::Brain => &[
                Curve([(12.0, 5.0), (10.6, 2.6), (6.8, 3.4), (6.5, 6.5)]),
                Curve([(6.5, 6.5), (3.8, 7.2), (3.4, 10.6), (5.0, 12.0)]),
                Curve([(5.0, 12.0), (3.4, 14.0), (4.6, 17.2), (7.0, 17.5)]),
                Curve([(7.0, 17.5), (7.4, 20.6), (11.0, 21.4), (12.0, 19.0)]),
                Line(&[(12.0, 5.0), (12.0, 19.0)]),
                Curve([(12.0, 5.0), (13.4, 2.6), (17.2, 3.4), (17.5, 6.5)]),
                Curve([(17.5, 6.5), (20.2, 7.2), (20.6, 10.6), (19.0, 12.0)]),
                Curve([(19.0, 12.0), (20.6, 14.0), (19.4, 17.2), (17.0, 17.5)]),
                Curve([(17.0, 17.5), (16.6, 20.6), (13.0, 21.4), (12.0, 19.0)]),
            ],
            Self::Copy => &[
                Panel([8.0, 8.0, 19.0, 19.0], 2.5),
                Line(&[(5.0, 15.0), (5.0, 7.0), (5.6, 5.6), (7.0, 5.0), (15.0, 5.0)]),
            ],
            Self::Plug => &[
                Line(&[(9.0, 4.0), (9.0, 8.0)]),
                Line(&[(15.0, 4.0), (15.0, 8.0)]),
                Line(&[(7.0, 12.0), (7.0, 8.0), (17.0, 8.0), (17.0, 12.0)]),
                Curve([(7.0, 12.0), (7.0, 14.8), (9.2, 17.0), (12.0, 17.0)]),
                Curve([(12.0, 17.0), (14.8, 17.0), (17.0, 14.8), (17.0, 12.0)]),
                Line(&[(12.0, 17.0), (12.0, 20.0)]),
            ],
            Self::Image => &[
                Panel([4.0, 5.0, 20.0, 19.0], 3.0),
                Line(&[
                    (5.0, 17.0),
                    (10.0, 12.0),
                    (14.0, 16.0),
                    (16.0, 14.0),
                    (19.0, 17.0),
                ]),
                Circle((15.5, 9.5), 1.2),
            ],
            Self::File => &[
                Closed(&[
                    (7.0, 4.0),
                    (13.5, 4.0),
                    (18.0, 8.5),
                    (18.0, 20.0),
                    (7.0, 20.0),
                ]),
                Line(&[(13.0, 4.0), (13.0, 9.0), (18.0, 9.0)]),
            ],
            Self::Folder => &[Closed(&[
                (4.0, 6.0),
                (10.0, 6.0),
                (12.0, 8.5),
                (20.0, 8.5),
                (20.0, 18.0),
                (4.0, 18.0),
            ])],
            Self::Expand => &[
                Line(&[(14.0, 5.0), (19.0, 5.0), (19.0, 10.0)]),
                Line(&[(10.0, 19.0), (5.0, 19.0), (5.0, 14.0)]),
                Line(&[(19.0, 5.0), (13.0, 11.0)]),
                Line(&[(5.0, 19.0), (11.0, 13.0)]),
            ],
            Self::Grid => &[
                Panel([4.0, 4.0, 11.0, 11.0], 2.0),
                Panel([13.0, 4.0, 20.0, 11.0], 2.0),
                Panel([4.0, 13.0, 11.0, 20.0], 2.0),
                Panel([13.0, 13.0, 20.0, 20.0], 2.0),
            ],
            Self::Place => &[
                Closed(&[
                    (5.0, 5.0),
                    (19.0, 5.0),
                    (19.0, 16.0),
                    (12.0, 16.0),
                    (8.0, 20.0),
                    (8.0, 16.0),
                    (5.0, 16.0),
                ]),
                Line(&[(9.0, 9.0), (15.0, 9.0)]),
                Line(&[(9.0, 12.0), (13.0, 12.0)]),
            ],
            Self::Undo => &[
                Line(&[(9.0, 5.0), (5.0, 9.0), (9.0, 13.0)]),
                Line(&[(5.0, 9.0), (14.0, 9.0)]),
                Curve([(14.0, 9.0), (20.0, 9.0), (20.0, 18.0), (14.0, 18.0)]),
                Line(&[(14.0, 18.0), (9.0, 18.0)]),
            ],
            Self::Branch => &[
                Circle((7.0, 6.0), 2.0),
                Circle((7.0, 18.0), 2.0),
                Circle((17.0, 8.0), 2.0),
                Line(&[(7.0, 8.0), (7.0, 16.0)]),
                Curve([(17.0, 10.0), (17.0, 14.0), (8.0, 12.0), (7.0, 16.0)]),
            ],
        }
    }
}

/// Paints `icon`, `side` points large, around `center`.
pub(crate) fn paint_line_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    side: f32,
    icon: LineIcon,
    color: Color32,
) {
    let scale = side / 24.0;
    // Thinner than this it would fade.
    let stroke = Stroke::new((1.7 * scale).max(1.1), color);
    let at = |(x, y): (f32, f32)| center + egui::vec2(x - 12.0, y - 12.0) * scale;
    for trace in icon.traces() {
        match trace {
            Trace::Line(points) => {
                let points = points.iter().copied().map(at).collect();
                painter.add(egui::Shape::line(points, stroke));
            }
            Trace::Closed(points) => {
                let points = points.iter().copied().map(at).collect();
                painter.add(egui::Shape::closed_line(points, stroke));
            }
            Trace::Curve(points) => {
                painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                    points.map(at),
                    false,
                    Color32::TRANSPARENT,
                    stroke,
                ));
            }
            Trace::Circle(middle, radius) => {
                painter.circle_stroke(at(*middle), radius * scale, stroke);
            }
            Trace::Panel([left, top, right, bottom], radius) => {
                let rect = egui::Rect::from_min_max(at((*left, *top)), at((*right, *bottom)));
                let radius = CornerRadius::from(radius * scale);
                painter.rect_stroke(rect, radius, stroke, StrokeKind::Middle);
            }
            Trace::Dot(middle) => {
                painter.circle_filled(at(*middle), stroke.width * 0.75, color);
            }
        }
    }
}

/// Linked-worktree mark beside the worktree name. Not the source-control toggle.
pub const LINKED_WORKTREE_ICON: f32 = 12.0;

/// Widest app-drawn header glyph (Explorer panel).
pub const ICON_GLYPH_WIDTH: f32 = 14.0;

/// Square hit target for an icon-only action at `height`.
pub fn icon_action_extent(height: f32) -> f32 {
    height.max(24.0)
}

/// Optional colors for the three source-control rings.
///
/// `None` keeps the icon's current color, including hover and selected.
/// The stem and curve are not part of this and always use that color.
#[derive(Debug, Clone, Copy, Default)]
pub struct SourceControlRings {
    /// Highest ring, about y=-4.25. New changes use [`SUCCESS`].
    pub highest: Option<Color32>,
    /// Vertically middle ring, the branch tip. Modified changes use [`WARNING`].
    pub middle: Option<Color32>,
    /// Lowest ring, about y=4.25. Deleted and conflicted changes use [`ERROR`].
    pub lowest: Option<Color32>,
}

/// The sync carets of the source-control icon: an up caret while commits wait
/// to be pushed, a down caret while commits wait to be pulled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncCarets {
    /// The current branch is ahead of its upstream.
    pub up: bool,
    /// The current branch is behind its upstream.
    pub down: bool,
}

/// What the source-control icon carries besides its glyph: the ring colors of
/// the open changes and the sync carets.
#[derive(Debug, Clone, Copy, Default)]
pub struct SourceControlMarks {
    /// Ring colors by change type.
    pub rings: SourceControlRings,
    /// Commits to push or pull.
    pub carets: SyncCarets,
}

/// Icon-only ghost action with a caller-supplied stable id.
///
/// The square target is at least 24 points, uses the same selected/hover/focus
/// treatment as [`ghost_action`], and exposes `label` as both the tooltip and
/// the accessibility name.
pub fn icon_action(
    ui: &mut Ui,
    id: egui::Id,
    glyph: IconGlyph,
    label: &str,
    selected: bool,
    height: f32,
    gap: Color32,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph,
            label,
            selected,
            height,
            gap,
            enabled: true,
            spinning: false,
            tone: None,
            rest: None,
            rings: None,
            carets: SyncCarets::default(),
        },
    )
}

/// Icon-only ghost action with an explicit enabled state.
#[allow(clippy::too_many_arguments)]
pub fn icon_action_enabled(
    ui: &mut Ui,
    id: egui::Id,
    glyph: IconGlyph,
    label: &str,
    selected: bool,
    height: f32,
    gap: Color32,
    enabled: bool,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph,
            label,
            selected,
            height,
            gap,
            enabled,
            spinning: false,
            tone: None,
            rest: None,
            rings: None,
            carets: SyncCarets::default(),
        },
    )
}

/// Icon-only ghost action whose glyph takes `tone` while hovered: `ACCENT` to
/// confirm, `ERROR` to remove or cancel.
pub fn icon_action_toned(
    ui: &mut Ui,
    id: egui::Id,
    glyph: IconGlyph,
    label: &str,
    tone: Color32,
    height: f32,
    gap: Color32,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph,
            label,
            selected: false,
            height,
            gap,
            enabled: true,
            spinning: false,
            tone: Some(tone),
            rest: None,
            rings: None,
            carets: SyncCarets::default(),
        },
    )
}

/// The globe of a browser, slowly turning while `in_use`.
pub fn globe_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    in_use: bool,
    height: f32,
    gap: Color32,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph: IconGlyph::Globe,
            label,
            selected: false,
            height,
            gap,
            enabled: true,
            spinning: in_use,
            tone: None,
            rest: None,
            rings: None,
            carets: SyncCarets::default(),
        },
    )
}

/// The switch of the desktop tool, brighter while it is `on`.
pub fn computer_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    on: bool,
    height: f32,
    gap: Color32,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph: IconGlyph::Computer,
            label,
            selected: false,
            height,
            gap,
            enabled: true,
            spinning: false,
            tone: None,
            rest: on.then_some(TEXT_SECONDARY),
            rings: None,
            carets: SyncCarets::default(),
        },
    )
}

fn frames_id() -> egui::Id {
    egui::Id::unique("made-shared-frames")
}

/// How far apart the frames are that something draws at even times, in this
/// pass or the last one. What else moves shows in them and needs none of its
/// own.
pub(crate) fn shared_frames(ctx: &egui::Context) -> Option<std::time::Duration> {
    let (pass, apart) = ctx.data(|data| data.get_temp(frames_id()))?;
    (ctx.cumulative_pass_nr().saturating_sub(pass) <= 1).then_some(apart)
}

/// Keeps the window repainting, with the next frame after `apart` or sooner.
pub(crate) fn keep_moving(ctx: &egui::Context, apart: std::time::Duration) {
    let known = shared_frames(ctx);
    ctx.request_repaint_after(known.map_or(apart, |known| known.min(apart)));
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| {
        // The slower one keeps the faster one, which says so in each pass.
        let known = data.get_temp::<(u64, std::time::Duration)>(frames_id());
        if known.is_none_or(|(at, known)| at != pass || apart < known) {
            data.insert_temp(frames_id(), (pass, apart));
        }
    });
}

/// How far apart the globe's meridians are.
const GLOBE_STEP: f32 = std::f32::consts::FRAC_PI_3;
const GLOBE_RADIUS: f32 = 5.75;

/// How far the globe `id` turned, in steps from its still image, which every
/// whole step shows again. It begins there, and once it is no longer `turning`
/// it goes on to the next one, so that it never jumps.
fn globe_turn(ui: &Ui, id: egui::Id, turning: bool) -> Option<f32> {
    const STEP_SECONDS: f64 = 1.1;
    let id = id.with("turn");
    let now = ui.input(|input| input.time);
    // When it began, and when it ends.
    let known = ui.data(|data| data.get_temp::<(f64, Option<f64>)>(id));
    let (began, ends) = match (known, turning) {
        (None, false) => return None,
        (None, true) => (now, None),
        (Some((began, _)), true) => (began, None),
        (Some((began, ends)), false) => {
            let whole = ((now - began) / STEP_SECONDS).ceil() * STEP_SECONDS;
            (began, ends.or(Some(began + whole)))
        }
    };
    if ends.is_some_and(|ends| now >= ends) {
        ui.data_mut(|data| data.remove::<(f64, Option<f64>)>(id));
        return None;
    }
    ui.data_mut(|data| data.insert_temp(id, (began, ends)));
    keep_moving(ui.ctx(), crate::metrics::BUSY_REPAINT_INTERVAL);
    Some(((now - began) / STEP_SECONDS).fract() as f32)
}

/// The globe glyph, `turned` by a part of a step: its outline and equator stand
/// still while the meridians pass, faded where they meet the outline.
fn paint_turning_globe(painter: &egui::Painter, center: egui::Pos2, turned: f32, color: Color32) {
    let stroke = Stroke::new(1.5, color);
    painter.circle_stroke(center, GLOBE_RADIUS, stroke);
    let across = egui::vec2(GLOBE_RADIUS, 0.0);
    painter.line_segment([center - across, center + across], stroke);
    for meridian in [-1.5, -0.5, 0.5] {
        let longitude = (meridian + turned) * GLOBE_STEP;
        let faded = color.gamma_multiply((longitude.cos() * 2.0).clamp(0.0, 1.0));
        let points = (0..=16).map(|step| {
            let latitude = (step as f32 / 16.0 - 0.5) * std::f32::consts::PI;
            let (up, out) = latitude.sin_cos();
            center + GLOBE_RADIUS * egui::vec2(out * longitude.sin(), up)
        });
        painter.add(egui::Shape::line(points.collect(), Stroke::new(1.5, faded)));
    }
}

/// Icon-only refresh action that spins smoothly while `spinning` is true.
pub fn refresh_icon_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    height: f32,
    gap: Color32,
    enabled: bool,
    spinning: bool,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph: IconGlyph::Refresh,
            label,
            selected: false,
            height,
            gap,
            enabled,
            spinning,
            tone: None,
            rest: None,
            rings: None,
            carets: SyncCarets::default(),
        },
    )
}

/// Source-control toggle. Ring overrides do not replace the stem, the curve,
/// or a ring whose change type is absent; the carets are drawn over the glyph
/// and take no ring color. The caller attaches the tooltip.
pub fn source_control_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    selected: bool,
    height: f32,
    gap: Color32,
    marks: SourceControlMarks,
) -> ActionResponse {
    icon_action_with(
        ui,
        id,
        IconActionOptions {
            glyph: IconGlyph::SourceControl,
            label,
            selected,
            height,
            gap,
            enabled: true,
            spinning: false,
            tone: None,
            rest: None,
            rings: Some(marks.rings),
            carets: marks.carets,
        },
    )
}

struct IconActionOptions<'a> {
    glyph: IconGlyph,
    label: &'a str,
    selected: bool,
    height: f32,
    gap: Color32,
    enabled: bool,
    /// The glyph moves: a refresh or a globe that turns.
    spinning: bool,
    /// Color of the glyph while hovered, in place of the primary text.
    tone: Option<Color32>,
    /// Color of the glyph at rest, in place of the inactive one.
    rest: Option<Color32>,
    rings: Option<SourceControlRings>,
    carets: SyncCarets,
}

fn icon_action_with(ui: &mut Ui, id: egui::Id, options: IconActionOptions<'_>) -> ActionResponse {
    let IconActionOptions {
        glyph,
        label,
        selected,
        height,
        gap,
        enabled,
        spinning,
        tone,
        rest,
        rings,
        carets,
    } = options;
    let extent = icon_action_extent(height);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(extent, extent), egui::Sense::hover());
    // Use `new_child` instead of `add_enabled_ui` so the disabled wrapper does
    // not advance the parent layout cursor a second time (doubling icon gaps).
    let mut builder = egui::UiBuilder::new().max_rect(rect);
    if !enabled {
        builder = builder.disabled();
    }
    let mut response = ui
        .new_child(builder)
        .interact(rect, id, egui::Sense::click());
    let hovered = enabled && response.hovered();
    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if selected {
        BG_SELECTED
    } else if hovered {
        BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let color = if !enabled {
        TEXT_DISABLED
    } else if let (true, Some(tone)) = (hovered, tone) {
        tone
    } else if selected || hovered {
        TEXT_PRIMARY
    } else {
        rest.unwrap_or_else(inactive_icon_color)
    };
    if spinning && matches!(glyph, IconGlyph::Refresh) {
        ui.ctx().request_repaint();
        const SPIN_SECONDS: f64 = 0.9;
        let phase = ui.input(|input| input.time) % SPIN_SECONDS;
        let angle = (phase / SPIN_SECONDS) as f32 * std::f32::consts::TAU;
        paint_refresh_glyph(ui.painter(), rect.center(), 24.0, angle, color);
    } else if let Some(turned) = (glyph == IconGlyph::Globe)
        .then(|| globe_turn(ui, id, spinning))
        .flatten()
    {
        paint_turning_globe(ui.painter(), rect.center(), turned, color);
    } else {
        paint_icon_with(ui.painter(), rect, glyph, color, rings, hovered, selected);
    }
    paint_sync_carets(ui.painter(), rect, carets);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if enabled && response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    let keyboard = enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = enabled && (response.clicked() || keyboard);
    // The caller of the source-control icon attaches what it tells.
    if rings.is_none() {
        response = response
            .on_hover_text(label.to_owned())
            .on_disabled_hover_text(label.to_owned());
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    ActionResponse {
        response,
        activated,
    }
}

/// A Windows or Linux caption button of the integrated title bar.
pub struct CaptionButtonSpec<'a> {
    pub id: egui::Id,
    pub glyph: IconGlyph,
    /// Tooltip and accessible name.
    pub name: &'a str,
    /// The painted rectangle, flush to the window corner.
    pub paint: egui::Rect,
    /// The part that takes the pointer; it excludes the resize ring band.
    pub interact: egui::Rect,
    /// Close window: an `ERROR` hover fill with a `BG_CLEAR_SOLID` glyph.
    pub danger: bool,
}

/// Draw one caption button: no fill at rest, a rectangular `BG_HOVER` fill
/// over the whole painted rectangle on hover (`ERROR` for Close window), an
/// inside focus ring, a tooltip and an accessible name. It is not a header
/// icon action and uses no rounded fill.
pub fn caption_button(ui: &mut Ui, spec: CaptionButtonSpec<'_>) -> ActionResponse {
    let CaptionButtonSpec {
        id,
        glyph,
        name,
        paint,
        interact,
        danger,
    } = spec;
    let mut response = ui.interact(interact, id, egui::Sense::click());
    let hovered = response.hovered();
    let (fill, color) = match (hovered, danger) {
        (true, true) => (ERROR, BG_CLEAR_SOLID),
        (true, false) => (BG_HOVER, TEXT_PRIMARY),
        (false, _) => (Color32::TRANSPARENT, inactive_icon_color()),
    };
    ui.painter().rect_filled(paint, CornerRadius::ZERO, fill);
    paint_icon(ui.painter(), paint, glyph, color);
    if response.has_focus() {
        paint_inside_focus_ring(ui.painter(), interact, CornerRadius::ZERO);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = response.clicked() || keyboard;
    response = response.on_hover_text(name.to_owned());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    ActionResponse {
        response,
        activated,
    }
}

/// Width of a sync caret.
pub const SYNC_CARET_WIDTH: f32 = 4.0;
/// Height of a sync caret.
pub const SYNC_CARET_HEIGHT: f32 = 2.8;

/// The sync carets inside the 24-point `target` of the source-control icon:
/// filled [`INFO`] triangles 4 by 2.8 points, the up caret's apex at y 2.6 and
/// the down caret's at y 21.4, their right edge 2.2 points from the target's
/// right edge. They are never recolored by rings, hover or selection.
fn paint_sync_carets(painter: &egui::Painter, target: egui::Rect, carets: SyncCarets) {
    let at = |x: f32, y: f32| target.min + egui::vec2(x, y);
    if carets.up {
        painter.add(egui::Shape::convex_polygon(
            vec![at(19.8, 2.6), at(21.8, 5.4), at(17.8, 5.4)],
            INFO,
            Stroke::NONE,
        ));
    }
    if carets.down {
        painter.add(egui::Shape::convex_polygon(
            vec![at(19.8, 21.4), at(21.8, 18.6), at(17.8, 18.6)],
            INFO,
            Stroke::NONE,
        ));
    }
}

/// The refresh glyph in a square box of `side` points centered on `center`,
/// turned by `angle` radians. At the 24-point icon box and no turn it is the
/// `Refresh` icon.
pub(crate) fn paint_refresh_glyph(
    painter: &egui::Painter,
    center: egui::Pos2,
    side: f32,
    angle: f32,
    color: Color32,
) {
    let scale = side / 24.0;
    let (sin, cos) = angle.sin_cos();
    let place = |x: f32, y: f32| center + egui::vec2(x * cos - y * sin, x * sin + y * cos) * scale;
    // Open arc from about -22° clockwise round to -68°, then a head.
    let radius = 5.0;
    let points: Vec<egui::Pos2> = (0..=24)
        .map(|step| {
            let arc = (-22.5_f32 + step as f32 * (315.0 / 24.0)).to_radians();
            place(arc.cos() * radius, arc.sin() * radius)
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.5 * scale, color)));
    painter.add(egui::Shape::convex_polygon(
        vec![place(4.13, -3.70), place(1.07, -2.59), place(2.76, -6.65)],
        color,
        Stroke::NONE,
    ));
}

pub(crate) fn paint_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    glyph: IconGlyph,
    color: Color32,
) {
    paint_icon_with(painter, rect, glyph, color, None, false, false);
}

/// Paint the three-ring `SourceControl` glyph tinted with per-change-type rings,
/// matching the `REPOS` header button.
pub(crate) fn paint_source_control_icon(
    painter: &egui::Painter,
    rect: egui::Rect,
    color: Color32,
    rings: SourceControlRings,
    hovered: bool,
    selected: bool,
) {
    paint_icon_with(
        painter,
        rect,
        IconGlyph::SourceControl,
        color,
        Some(rings),
        hovered,
        selected,
    );
}

fn paint_icon_with(
    painter: &egui::Painter,
    rect: egui::Rect,
    glyph: IconGlyph,
    color: Color32,
    rings: Option<SourceControlRings>,
    hovered: bool,
    selected: bool,
) {
    let center = rect.center();
    let point = |x: f32, y: f32| center + egui::vec2(x, y);
    let stroke = Stroke::new(1.5, color);
    let line = |points: Vec<egui::Pos2>| {
        painter.add(egui::Shape::line(points, stroke));
    };
    match glyph {
        IconGlyph::Plus => {
            line(vec![point(-6.0, 0.0), point(6.0, 0.0)]);
            line(vec![point(0.0, -6.0), point(0.0, 6.0)]);
        }
        IconGlyph::PanelRight => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            line(vec![point(2.0, -5.5), point(2.0, 5.5)]);
        }
        IconGlyph::Close => {
            line(vec![point(-3.5, -3.5), point(3.5, 3.5)]);
            line(vec![point(3.5, -3.5), point(-3.5, 3.5)]);
        }
        IconGlyph::Terminal => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            line(vec![point(-3.5, -2.5), point(-1.0, 0.0), point(-3.5, 2.5)]);
            line(vec![point(-0.25, 2.5), point(2.75, 2.5)]);
        }
        IconGlyph::SourceControl => {
            // Hollow rings. `circle_stroke` paints outside the radius, so this
            // inner radius keeps the 1.5 stroke inside the 14px glyph box.
            let ring = 1.25;
            let join = ring + stroke.width * 0.5;
            let top = point(-3.25, -4.25);
            let bottom = point(-3.25, 4.25);
            let right = point(3.75, -1.0);
            // Stem only between the top and bottom rings, stopping in the ring
            // stroke so a cap cannot cross the hollow center.
            line(vec![point(-3.25, -4.25 + join), point(-3.25, 4.25 - join)]);
            // Branch leaves the middle of the stem and meets the right ring
            // along its radius, one bend, no extra node.
            let start = point(-3.25 + stroke.width * 0.5, 0.35);
            let outward = start - right;
            let outward = outward / outward.length();
            let end = right + outward * join;
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [
                    start,
                    start + egui::vec2(2.2, -0.15),
                    end + outward * 2.0,
                    end,
                ],
                false,
                Color32::TRANSPARENT,
                stroke,
            ));
            // Stem and curve stay on `stroke`. Only the three existing rings
            // may take a change color; an absent type keeps the icon color.
            // A status color fills the interior while hovered or selected.
            // The 1.5 stroke sits outside this radius, so the fill stops at
            // the hollow edge. An absent type stays hollow.
            let rings = rings.unwrap_or_default();
            let paint_ring = |at: egui::Pos2, tint: Option<Color32>| {
                let ring_color = tint.unwrap_or(color);
                if (hovered || selected) && tint.is_some() {
                    painter.circle_filled(at, ring, ring_color);
                }
                painter.circle_stroke(at, ring, Stroke::new(stroke.width, ring_color));
            };
            paint_ring(top, rings.highest);
            paint_ring(right, rings.middle);
            paint_ring(bottom, rings.lowest);
        }
        IconGlyph::Folders => {
            // Classic folder outline: a body with a tab raised on its top
            // left, one closed stroke. Corners are rounded like the 2px rect
            // glyphs; the tab's slant joints take a smaller radius.
            let (left, right, tab_top, shoulder, bottom) = (-6.5, 6.5, -5.0, -3.0, 5.0);
            let corners = [
                (point(left, bottom), 2.0),
                (point(left, tab_top), 1.5),
                (point(-1.25, tab_top), 0.75),
                (point(0.5, shoulder), 0.75),
                (point(right, shoulder), 2.0),
                (point(right, bottom), 2.0),
            ];
            let mut outline = Vec::new();
            for (index, &(at, radius)) in corners.iter().enumerate() {
                let prev = corners[(index + corners.len() - 1) % corners.len()].0;
                let next = corners[(index + 1) % corners.len()].0;
                let enter = at + (prev - at).normalized() * radius;
                let leave = at + (next - at).normalized() * radius;
                // Quadratic Bézier from `enter` through the corner to `leave`.
                for step in 0..=4 {
                    let t = step as f32 / 4.0;
                    let u = 1.0 - t;
                    outline.push(egui::pos2(
                        u * u * enter.x + 2.0 * u * t * at.x + t * t * leave.x,
                        u * u * enter.y + 2.0 * u * t * at.y + t * t * leave.y,
                    ));
                }
            }
            painter.add(egui::Shape::closed_line(outline, stroke));
        }
        IconGlyph::Servers => {
            // Rack face, not a key and not a 14×11 panel. The Explorer and
            // terminal glyph finders key on that size. Two bays stay readable
            // inside the 14px menu slot.
            let body = egui::Rect::from_center_size(center, egui::vec2(12.0, 10.0));
            painter.rect_stroke(body, CornerRadius::same(2), stroke, StrokeKind::Middle);
            for y in [-2.15, 2.15] {
                painter.circle_filled(point(-3.35, y), 0.85, color);
                line(vec![point(-1.7, y), point(4.0, y)]);
            }
        }
        IconGlyph::Computer => {
            let screen = egui::Rect::from_min_max(point(-6.5, -5.5), point(6.5, 3.5));
            painter.rect_stroke(screen, CornerRadius::same(2), stroke, StrokeKind::Middle);
            line(vec![point(0.0, 3.5), point(0.0, 5.75)]);
            line(vec![point(-3.5, 5.75), point(3.5, 5.75)]);
        }
        IconGlyph::Search => {
            painter.circle_stroke(point(-1.0, -1.0), 3.25, Stroke::new(1.25, color));
            painter.line_segment(
                [point(1.75, 1.75), point(4.5, 4.5)],
                Stroke::new(1.25, color),
            );
        }
        IconGlyph::Branch => {
            let thin = Stroke::new(1.0, color);
            painter.line_segment([point(-2.5, -1.75), point(-2.5, 1.75)], thin);
            painter.line_segment([point(-2.5, 1.0), point(1.5, 0.0)], thin);
            for (x, y) in [(-2.5, -3.25), (-2.5, 3.25), (2.75, -1.0)] {
                painter.circle_stroke(point(x, y), 1.0, thin);
            }
        }
        IconGlyph::Warning => {
            let thin = Stroke::new(1.25, color);
            painter.add(egui::Shape::closed_line(
                vec![point(0.0, -4.75), point(5.25, 4.5), point(-5.25, 4.5)],
                thin,
            ));
            painter.line_segment([point(0.0, -1.5), point(0.0, 1.25)], thin);
            painter.circle_filled(point(0.0, 2.9), 0.7, color);
        }
        IconGlyph::GitRepository => {
            // The source-control branch with hollow rings and no change tint.
            paint_icon_with(
                painter,
                rect,
                IconGlyph::SourceControl,
                color,
                None,
                false,
                false,
            );
        }
        IconGlyph::Globe => {
            paint_turning_globe(painter, center, 0.0, color);
        }
        IconGlyph::OpenExternal => {
            // A box with an arrow that leaves by its corner.
            line(vec![
                point(0.0, -4.5),
                point(-5.0, -4.5),
                point(-5.0, 5.0),
                point(4.5, 5.0),
                point(4.5, 0.0),
            ]);
            line(vec![point(-0.5, 0.5), point(5.5, -5.5)]);
            line(vec![point(1.5, -5.5), point(5.5, -5.5), point(5.5, -1.5)]);
        }
        IconGlyph::Power => {
            // A ring open at the top, around a stem.
            let ring = (0..=20).map(|step| {
                let angle = (-55.0 + step as f32 * 14.5).to_radians();
                point(5.5 * angle.cos(), 0.75 + 5.5 * angle.sin())
            });
            line(ring.collect());
            line(vec![point(0.0, -6.0), point(0.0, 0.0)]);
        }
        IconGlyph::Back => {
            line(vec![point(5.5, 0.0), point(-5.0, 0.0)]);
            line(vec![point(-1.0, -4.0), point(-5.0, 0.0), point(-1.0, 4.0)]);
        }
        IconGlyph::Forward => {
            line(vec![point(-5.5, 0.0), point(5.0, 0.0)]);
            line(vec![point(1.0, -4.0), point(5.0, 0.0), point(1.0, 4.0)]);
        }
        IconGlyph::SplitTerminal => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            line(vec![point(0.5, -5.5), point(0.5, 5.5)]);
            line(vec![point(-4.5, -2.0), point(-2.5, 0.0), point(-4.5, 2.0)]);
        }
        IconGlyph::SplitChat => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            // The bubble needs more room than the prompt.
            line(vec![point(2.0, -5.5), point(2.0, 5.5)]);
            painter.add(egui::Shape::closed_line(
                vec![
                    point(-4.9, -2.9),
                    point(-0.2, -2.9),
                    point(-0.2, 0.7),
                    point(-2.2, 0.7),
                    point(-3.7, 2.7),
                    point(-3.7, 0.7),
                    point(-4.9, 0.7),
                ],
                stroke,
            ));
        }
        IconGlyph::FullPane => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            line(vec![point(-7.0, -2.5), point(7.0, -2.5)]);
        }
        IconGlyph::PageSize => {
            // A phone in front of a screen.
            line(vec![
                point(-1.0, 3.5),
                point(-7.0, 3.5),
                point(-7.0, -5.5),
                point(5.5, -5.5),
                point(5.5, -3.5),
            ]);
            let phone = egui::Rect::from_min_max(point(1.5, -1.5), point(7.0, 6.0));
            painter.rect_stroke(phone, CornerRadius::same(1), stroke, StrokeKind::Middle);
        }
        IconGlyph::Contrast => {
            painter.circle_stroke(center, 6.0, stroke);
            let half = (0..=12).map(|step| {
                let angle = std::f32::consts::PI * (step as f32 / 12.0 - 0.5);
                point(6.0 * angle.cos(), 6.0 * angle.sin())
            });
            painter.add(egui::Shape::convex_polygon(
                half.collect(),
                color,
                Stroke::NONE,
            ));
        }
        IconGlyph::Person => {
            painter.circle_stroke(point(0.0, -3.0), 2.8, stroke);
            let shoulders = (0..=12).map(|step| {
                let angle = std::f32::consts::PI * (1.0 + step as f32 / 12.0);
                point(5.5 * angle.cos(), 6.0 + 4.5 * angle.sin())
            });
            line(shoulders.collect());
        }
        IconGlyph::Up => {
            line(vec![point(0.0, 5.5), point(0.0, -5.0)]);
            line(vec![point(-4.0, -1.0), point(0.0, -5.0), point(4.0, -1.0)]);
        }
        IconGlyph::Refresh => paint_refresh_glyph(painter, center, 24.0, 0.0, color),
        IconGlyph::Save => {
            // Floppy-disk outline with a chamfered top-right corner, top label
            // shutter, and bottom write area, matching the 14px glyph box.
            painter.add(egui::Shape::closed_line(
                vec![
                    point(-5.5, -5.5),
                    point(2.5, -5.5),
                    point(5.5, -2.5),
                    point(5.5, 5.5),
                    point(-5.5, 5.5),
                ],
                stroke,
            ));
            line(vec![
                point(-2.75, -5.5),
                point(-2.75, -1.75),
                point(1.75, -1.75),
                point(1.75, -5.5),
            ]);
            line(vec![
                point(-3.0, 5.5),
                point(-3.0, 1.25),
                point(3.0, 1.25),
                point(3.0, 5.5),
            ]);
        }
        IconGlyph::Copy => {
            // Front sheet with a back sheet peeking out at top-right.
            let front = egui::Rect::from_min_max(point(-4.5, -1.5), point(2.5, 5.5));
            painter.rect_stroke(front, CornerRadius::same(1), stroke, StrokeKind::Middle);
            line(vec![
                point(-1.5, -1.5),
                point(-1.5, -4.5),
                point(4.5, -4.5),
                point(4.5, 1.5),
                point(2.5, 1.5),
            ]);
        }
        IconGlyph::DiffUnified => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            for y in [-1.75, 1.75] {
                line(vec![point(-3.75, y), point(3.75, y)]);
            }
        }
        IconGlyph::DiffSideBySide => {
            let panel = egui::Rect::from_center_size(center, egui::vec2(ICON_GLYPH_WIDTH, 11.0));
            painter.rect_stroke(panel, CornerRadius::same(2), stroke, StrokeKind::Middle);
            line(vec![point(0.0, -5.5), point(0.0, 5.5)]);
            // Text in both columns tells it from `PanelRight`.
            for y in [-1.75, 1.75] {
                line(vec![point(-4.5, y), point(-2.25, y)]);
                line(vec![point(2.25, y), point(4.5, y)]);
            }
        }
        IconGlyph::Annotate => {
            // The pencil stands out at the top: lower, both are in the middle.
            let point = |x: f32, y: f32| point(x - 0.25, y + 0.5);
            // The pencil enters at the corner that the bubble leaves open.
            line(vec![
                point(0.75, -5.0),
                point(-6.0, -5.0),
                point(-6.0, 3.0),
                point(-3.75, 3.0),
                point(-3.75, 5.75),
                point(-1.0, 3.0),
                point(5.5, 3.0),
                point(5.5, 0.5),
            ]);
            // Along its axis from the tip, and across it.
            let pencil = [
                (0.0, 0.0),
                (2.6, -1.45),
                (9.0, -1.45),
                (9.0, 1.45),
                (2.6, 1.45),
            ];
            let turn = std::f32::consts::FRAC_1_SQRT_2;
            let pencil = pencil.map(|(along, across)| {
                point(
                    -0.75 + turn * (along + across),
                    0.5 + turn * (across - along),
                )
            });
            painter.add(egui::Shape::closed_line(pencil.to_vec(), stroke));
        }
        IconGlyph::Chat => {
            // The front one covers a corner of the one behind.
            line(vec![
                point(2.25, -3.75),
                point(2.25, -5.75),
                point(-6.25, -5.75),
                point(-6.25, 0.5),
                point(-4.75, 0.5),
                point(-4.75, 2.75),
                point(-3.25, 1.25),
            ]);
            painter.add(egui::Shape::closed_line(
                vec![
                    point(-1.75, -1.75),
                    point(6.25, -1.75),
                    point(6.25, 3.75),
                    point(4.75, 3.75),
                    point(4.75, 6.0),
                    point(2.5, 3.75),
                    point(-1.75, 3.75),
                ],
                stroke,
            ));
        }
        IconGlyph::OpenFile => {
            painter.add(egui::Shape::closed_line(
                vec![
                    point(-4.5, -5.75),
                    point(1.0, -5.75),
                    point(4.5, -2.25),
                    point(4.5, 5.75),
                    point(-4.5, 5.75),
                ],
                stroke,
            ));
            line(vec![
                point(1.0, -5.75),
                point(1.0, -2.25),
                point(4.5, -2.25),
            ]);
        }
        IconGlyph::ChevronDown => {
            line(vec![
                point(-4.5, -2.25),
                point(0.0, 2.25),
                point(4.5, -2.25),
            ]);
        }
        IconGlyph::More => {
            for x in [-4.0, 0.0, 4.0] {
                painter.circle_filled(point(x, 0.0), 1.2, color);
            }
        }
        IconGlyph::Check => {
            line(vec![point(-4.5, 0.5), point(-1.5, 3.5), point(4.5, -3.5)]);
        }
        IconGlyph::Undo | IconGlyph::UndoAll => {
            // An arc from the lower right over the top to the left, ending in
            // a head that points down. Over lines for every change at once.
            let all = matches!(glyph, IconGlyph::UndoAll);
            let (arc_center, radius) = if all {
                (point(0.0, -1.5), 3.8)
            } else {
                (point(0.0, 0.5), 4.8)
            };
            let points: Vec<egui::Pos2> = (0..=20)
                .map(|step| {
                    let angle = (25.0_f32 - step as f32 * (185.0 / 20.0)).to_radians();
                    arc_center + egui::vec2(angle.cos(), angle.sin()) * radius
                })
                .collect();
            let end = points[points.len() - 1];
            line(points);
            let angle = (25.0_f32 - 185.0).to_radians();
            let tangent = egui::vec2(angle.sin(), -angle.cos());
            let across = egui::vec2(-tangent.y, tangent.x);
            let tip = end + tangent * 2.6;
            painter.add(egui::Shape::convex_polygon(
                vec![tip, end + across * 2.3, end - across * 2.3],
                color,
                Stroke::NONE,
            ));
            if all {
                line(vec![point(-5.0, 3.5), point(5.0, 3.5)]);
                line(vec![point(-5.0, 6.0), point(2.0, 6.0)]);
            }
        }
        IconGlyph::Trash => {
            // Lid with a handle, and a tapered body with two ribs.
            line(vec![point(-5.0, -3.0), point(5.0, -3.0)]);
            line(vec![
                point(-1.8, -3.0),
                point(-1.8, -5.0),
                point(1.8, -5.0),
                point(1.8, -3.0),
            ]);
            line(vec![
                point(-3.6, -3.0),
                point(-3.0, 5.0),
                point(3.0, 5.0),
                point(3.6, -3.0),
            ]);
            line(vec![point(-1.1, -0.5), point(-1.1, 2.5)]);
            line(vec![point(1.1, -0.5), point(1.1, 2.5)]);
        }
        IconGlyph::Minimize => {
            line(vec![point(-5.0, 0.0), point(5.0, 0.0)]);
        }
        IconGlyph::Maximize => {
            let square = egui::Rect::from_center_size(center, egui::vec2(10.0, 10.0));
            painter.rect_stroke(square, CornerRadius::same(1), stroke, StrokeKind::Middle);
        }
        IconGlyph::Restore => {
            // The back sheet shows only its top and right edges behind the
            // front one, so Restore differs from Maximize by shape.
            let front = egui::Rect::from_min_max(point(-5.0, -2.0), point(2.0, 5.0));
            painter.rect_stroke(front, CornerRadius::same(1), stroke, StrokeKind::Middle);
            line(vec![
                point(-2.0, -2.0),
                point(-2.0, -5.0),
                point(5.0, -5.0),
                point(5.0, 2.0),
                point(2.0, 2.0),
            ]);
        }
        IconGlyph::LinkedWorktree => {
            // Worktree-compact: a short stem forks into two right-pointing
            // chevrons. Cap-sized dots stand in for round ends; egui lines
            // have no cap style. Not the three-ring source-control toggle.
            let cap = stroke.width * 0.5;
            let fork = point(-0.7, 0.0);
            line(vec![point(-4.6, 0.0), fork]);
            painter.circle_filled(point(-4.6, 0.0), cap, color);
            painter.circle_filled(fork, cap, color);
            for through_y in [-2.2, 2.2] {
                let through = egui::vec2(2.0, through_y);
                let from_fork = through - egui::vec2(-0.7, 0.0);
                let unit = from_fork / from_fork.length();
                let perp = egui::vec2(-unit.y, unit.x);
                let tip = through + unit * 3.2;
                let back = tip - unit * 1.7;
                line(vec![fork, point(through.x, through.y), point(tip.x, tip.y)]);
                for barb in [back + perp * 1.15, back - perp * 1.15] {
                    line(vec![point(barb.x, barb.y), point(tip.x, tip.y)]);
                    painter.circle_filled(point(barb.x, barb.y), cap, color);
                }
                painter.circle_filled(point(tip.x, tip.y), cap, color);
            }
        }
    }
}

/// Ghost action with a caller-supplied stable widget id.
///
/// The id keeps keyboard focus and widget memory scoped to one workspace or one
/// card action instead of leaking between workspace tabs. `gap` is the surface
/// color under the control so the focus ring keeps the contract's two-pixel gap.
pub fn ghost_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    selected: bool,
    height: f32,
    gap: Color32,
) -> ActionResponse {
    ghost_action_with(ui, id, label, selected, height, gap, true)
}

const CONTEXT_MENU_FONT_SIZE: f32 = 11.5;
const CONTEXT_MENU_PAD_X: f32 = 12.0;

/// Width that fits the widest label in a context menu with horizontal padding.
pub fn context_menu_width(ui: &Ui, labels: &[&str]) -> f32 {
    let font = FontId::proportional(CONTEXT_MENU_FONT_SIZE);
    let widest = labels
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), TEXT_SECONDARY)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    (widest + CONTEXT_MENU_PAD_X * 2.0).ceil()
}

/// Full-width menu row action for context menus.
///
/// Allocates `menu_width` (or wider if the label needs more space), left-aligns
/// the label, and disables interaction when `enabled` is `false` so disabled
/// items are skipped by Tab navigation.
pub fn context_menu_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    enabled: bool,
    menu_width: f32,
) -> ActionResponse {
    let font = FontId::proportional(CONTEXT_MENU_FONT_SIZE);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), TEXT_SECONDARY)
        .size()
        .x;
    let width = menu_width.max((text_width + CONTEXT_MENU_PAD_X * 2.0).ceil());
    let height = 26.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let response = ui
        .add_enabled_ui(enabled, |ui| ui.interact(rect, id, egui::Sense::click()))
        .inner;
    let hovered = enabled && response.hovered();
    let fill = if hovered {
        BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let color = if !enabled {
        TEXT_DISABLED
    } else if hovered {
        TEXT_PRIMARY
    } else {
        TEXT_SECONDARY
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    ui.painter().galley(
        egui::pos2(
            rect.left() + CONTEXT_MENU_PAD_X,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if enabled && response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), BG_CARD);
    }
    let keyboard = enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = enabled && (response.clicked() || keyboard);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    ActionResponse {
        response,
        activated,
    }
}

/// Ghost action with an explicit enabled state.
pub fn ghost_action_with(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    selected: bool,
    height: f32,
    gap: Color32,
    enabled: bool,
) -> ActionResponse {
    let font = FontId::proportional(11.5);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), TEXT_TERTIARY)
        .size()
        .x;
    let width = (text_width + 16.0).max(28.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, height.max(24.0)), egui::Sense::hover());
    let mut response = ui.interact(rect, id, egui::Sense::click());
    if !enabled {
        response = response.on_disabled_hover_text("Unavailable");
    }
    let hovered = enabled && response.hovered();
    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if selected {
        BG_SELECTED
    } else if hovered {
        BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    let color = if !enabled {
        TEXT_DISABLED
    } else if selected || hovered {
        TEXT_PRIMARY
    } else {
        TEXT_TERTIARY
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    if enabled && hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if enabled && response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    let keyboard = enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = enabled && (response.clicked() || keyboard);
    ActionResponse {
        response,
        activated,
    }
}

/// Leading mark on a new-tab menu row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuLeading {
    /// App-drawn chrome glyph, colored with the label.
    Glyph(IconGlyph),
    /// Vendored SVG. Painted at 16px with the default white tint, so hover does not recolor it.
    Image {
        /// `bytes://` URI that keys the texture cache.
        uri: &'static str,
        /// Embedded SVG document.
        bytes: &'static [u8],
    },
}

/// Galley origin that puts the letterform body on `center_y`.
///
/// The body runs from the tight ink top to the baseline. `mesh_bounds` also
/// extends through descenders, so centering that box would lift "OpenCode"
/// above "Terminal".
fn menu_label_origin_y(galley: &egui::Galley, center_y: f32) -> f32 {
    let Some(row) = galley.rows.first() else {
        return center_y - galley.size().y * 0.5;
    };
    let Some(glyph) = row.glyphs.first() else {
        return center_y - galley.size().y * 0.5;
    };
    let baseline = row.pos.y + glyph.pos.y;
    let ink_top = galley.mesh_bounds.min.y;
    let body_center = if ink_top.is_finite() {
        (ink_top + baseline) * 0.5
    } else {
        baseline - glyph.font_face_ascent * 0.5
    };
    center_y - body_center
}

/// Opacity of a menu section caption over `TEXT_TERTIARY`: dimmer than the
/// items at rest (also `TEXT_TERTIARY`), so it does not read as one, and
/// still 4.63:1 on `BG_CARD`.
const MENU_CAPTION_OPACITY: f32 = 0.78;

/// The caption of a section of menu items, after a short soft rule: a 10px
/// rule 4px in, then the 10.5px caption in [`MENU_CAPTION_OPACITY`]
/// `TEXT_TERTIARY`, on a 22px row. The row is only as wide as the caption, so
/// it never widens the menu. Returns the end of the caption: pass it to
/// [`paint_menu_section_rule`] once every item is laid out.
pub fn menu_section_caption(ui: &mut Ui, caption: &str) -> egui::Pos2 {
    let color = TEXT_TERTIARY.gamma_multiply(MENU_CAPTION_OPACITY);
    let galley = ui
        .painter()
        .layout_no_wrap(caption.to_owned(), FontId::proportional(10.5), color);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(20.0 + galley.size().x, 22.0),
        egui::Sense::hover(),
    );
    let y = rect.center().y;
    paint_menu_rule(ui, rect.left() + 4.0, rect.left() + 14.0, y);
    let origin = egui::pos2(rect.left() + 20.0, y - galley.size().y * 0.5);
    let end = egui::pos2(origin.x + galley.size().x, y);
    ui.painter().galley(origin, galley, color);
    end
}

/// A 1px `BORDER` line at 70% from `left` to `right` at `y`.
fn paint_menu_rule(ui: &Ui, left: f32, right: f32, y: f32) {
    if right <= left {
        return;
    }
    ui.painter().rect_filled(
        egui::Rect::from_min_max(egui::pos2(left, y - 0.5), egui::pos2(right, y + 0.5)),
        CornerRadius::ZERO,
        BORDER.gamma_multiply(0.7),
    );
}

/// The soft rule that runs from a section caption's `end`, 6px after it, to
/// the right edge of the items laid out so far, 4px in.
pub fn paint_menu_section_rule(ui: &Ui, end: egui::Pos2) {
    paint_menu_rule(ui, end.x + 6.0, ui.min_rect().right() - 4.0, end.y);
}

/// A menu item with a 16px leading mark and a label, as wide as its content:
/// no fill at rest, `BG_HOVER` with a primary label on
/// hover, like [`ghost_action`], and the focus ring on keyboard focus. `name`
/// is its accessible name, which can say what a section caption implies;
/// `gap` is the surface under the item.
pub(crate) fn menu_action(
    ui: &mut Ui,
    id: egui::Id,
    leading: MenuLeading,
    (label, name): (&str, &str),
    height: f32,
    gap: Color32,
) -> ActionResponse {
    let font = FontId::proportional(11.5);
    let galley_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), TEXT_TERTIARY)
        .size()
        .x;
    let width = 8.0 + 16.0 + 6.0 + galley_width + 8.0;
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, height.max(24.0)), egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click());
    let hovered = response.hovered();
    let (fill, color) = if hovered {
        (BG_HOVER, TEXT_PRIMARY)
    } else {
        (Color32::TRANSPARENT, TEXT_TERTIARY)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 8.0, rect.center().y - 8.0),
        egui::Vec2::splat(16.0),
    );
    match leading {
        MenuLeading::Glyph(glyph) => paint_icon(ui.painter(), icon_rect, glyph, color),
        MenuLeading::Image { uri, bytes } => {
            egui::Image::from_bytes(uri, bytes).paint_at(ui, icon_rect);
        }
    }
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    ui.painter().galley(
        egui::pos2(
            icon_rect.right() + 6.0,
            menu_label_origin_y(&galley, rect.center().y),
        ),
        galley,
        color,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = response.clicked() || keyboard;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    ActionResponse {
        response,
        activated,
    }
}

/// Fill and label color of an Open workspace launch button. Every launch
/// button, Terminal and each TUI alike, shares these: rest `BG_SELECTED` with
/// a `TEXT_SECONDARY` label, hover `ACCENT_TINT` with `TEXT_PRIMARY`, pressed
/// `BG_HOVER` with `TEXT_PRIMARY`. No stroke and no accent fill.
pub fn launch_button_colors(hovered: bool, pressed: bool) -> (Color32, Color32) {
    if pressed {
        (BG_HOVER, TEXT_PRIMARY)
    } else if hovered {
        (ACCENT_TINT, TEXT_PRIMARY)
    } else {
        (BG_SELECTED, TEXT_SECONDARY)
    }
}

/// Opacity of a disabled launch button; its shape is unchanged.
pub const LAUNCH_DISABLED_OPACITY: f32 = 0.45;

/// Width of a launch button with `label` at `height` (26 wide, 24 compact).
pub fn launch_button_width(ui: &Ui, label: &str, height: f32, icon_only: bool) -> f32 {
    let (left, right) = launch_button_padding(height);
    if icon_only {
        return left + 16.0 + left;
    }
    let text = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            FontId::proportional(BUTTON_SIZE),
            TEXT_SECONDARY,
        )
        .size()
        .x;
    left + 16.0 + 6.0 + text + right
}

/// The label of a launch button and whether only its icon is painted.
pub(crate) struct LaunchLabel<'a> {
    pub text: &'a str,
    pub icon_only: bool,
}

fn launch_button_padding(height: f32) -> (f32, f32) {
    if height < 26.0 {
        (8.0, 10.0)
    } else {
        (10.0, 12.0)
    }
}

/// One Open workspace launch button: radius 6, `height` tall, a 16px leading
/// mark and a label, painted with [`launch_button_colors`] and the 2px gap
/// plus 1.5px `FOCUS` ring on keyboard focus. A disabled button keeps the shape
/// at reduced opacity and shows `tooltip` as the reason. An `icon_only` button
/// leaves its label to the tooltip and the accessible name.
pub(crate) fn launch_action(
    ui: &mut Ui,
    id: egui::Id,
    leading: MenuLeading,
    LaunchLabel {
        text: label,
        icon_only,
    }: LaunchLabel<'_>,
    height: f32,
    enabled: bool,
    tooltip: impl Fn(&mut egui::Ui),
) -> ActionResponse {
    let width = launch_button_width(ui, label, height, icon_only);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    // A disabled button stays a Tab stop so its reason is reachable from the
    // keyboard; it never activates.
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::FOCUSABLE
    };
    let response = ui.interact(rect, id, sense);
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let (fill, text) = launch_button_colors(hovered, pressed);
    let opacity = if enabled {
        1.0
    } else {
        LAUNCH_DISABLED_OPACITY
    };
    let fill = fill.gamma_multiply(opacity);
    let text = text.gamma_multiply(opacity);
    ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    let (left, _) = launch_button_padding(height);
    let icon_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + left, rect.center().y - 8.0),
        egui::Vec2::splat(16.0),
    );
    match leading {
        MenuLeading::Glyph(glyph) => paint_icon(ui.painter(), icon_rect, glyph, text),
        MenuLeading::Image { uri, bytes } => {
            egui::Image::from_bytes(uri, bytes)
                .tint(Color32::WHITE.gamma_multiply(opacity))
                .paint_at(ui, icon_rect);
        }
    }
    if !icon_only {
        let galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), FontId::proportional(BUTTON_SIZE), text);
        ui.painter().galley(
            egui::pos2(
                icon_rect.right() + 6.0,
                menu_label_origin_y(&galley, rect.center().y),
            ),
            galley,
            text,
        );
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), BG_CARD);
    }
    let keyboard = enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = enabled && (response.clicked() || keyboard);
    if !enabled && response.has_focus() {
        response.show_tooltip_ui(&tooltip);
    }
    let response = response.on_hover_ui(&tooltip);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    ActionResponse {
        response,
        activated,
    }
}

/// Secondary button with an explicit control boundary.
pub fn secondary_button(ui: &mut Ui, label: &str, height: f32) -> egui::Response {
    secondary_button_with(ui, label, height, true)
}

/// Secondary button with an explicit enabled state.
pub fn secondary_button_with(
    ui: &mut Ui,
    label: &str,
    height: f32,
    enabled: bool,
) -> egui::Response {
    filled_button(
        ui,
        label,
        height,
        ButtonColors {
            rest: if enabled { BG_ELEVATED } else { BG_CARD },
            hover: if enabled { ACCENT_TINT } else { BG_CARD },
            pressed: BG_SELECTED,
            text: if enabled {
                TEXT_SECONDARY
            } else {
                TEXT_DISABLED
            },
            hover_text: TEXT_PRIMARY,
            stroke: Stroke::new(1.0, if enabled { BORDER_CONTROL } else { BORDER }),
            hover_stroke: Stroke::new(1.0, BORDER_CONTROL_HOVER),
        },
        enabled,
    )
}

/// Primary accent button. The only accent-filled control in the product.
pub fn primary_button(ui: &mut Ui, label: &str, height: f32, enabled: bool) -> egui::Response {
    filled_button(
        ui,
        label,
        height,
        ButtonColors {
            rest: if enabled { ACCENT } else { BG_CARD },
            hover: ACCENT_HOVER,
            pressed: ACCENT_PRESSED,
            text: if enabled { ACCENT_TEXT } else { TEXT_DISABLED },
            hover_text: ACCENT_TEXT,
            stroke: Stroke::NONE,
            hover_stroke: Stroke::NONE,
        },
        enabled,
    )
}

/// Primary action with a caller-supplied stable widget id.
pub fn primary_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    height: f32,
    enabled: bool,
    gap: Color32,
) -> ActionResponse {
    primary_action_sized(ui, id, label, 0.0, height, enabled, gap)
}

/// [`primary_action`] at least `min_width` wide, its label centered.
pub fn primary_action_sized(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    min_width: f32,
    height: f32,
    enabled: bool,
    gap: Color32,
) -> ActionResponse {
    filled_action(
        ui,
        id,
        label,
        egui::vec2(min_width, height),
        ButtonColors {
            rest: if enabled { ACCENT } else { BG_CARD },
            hover: ACCENT_HOVER,
            pressed: ACCENT_PRESSED,
            text: if enabled { ACCENT_TEXT } else { TEXT_DISABLED },
            hover_text: ACCENT_TEXT,
            stroke: Stroke::NONE,
            hover_stroke: Stroke::NONE,
        },
        gap,
        enabled,
    )
}

/// A labeled on/off toggle with an app-drawn check box, a visible focus ring,
/// pointer and Enter/Space activation, and a checkbox accessibility role.
pub fn toggle_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    on: bool,
    height: f32,
    gap: Color32,
) -> ActionResponse {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::proportional(BODY_SIZE),
        TEXT_SECONDARY,
    );
    let box_size = 12.0;
    let target_height = height.max(24.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(box_size + 8.0 + galley.size().x + 8.0, target_height),
        egui::Sense::hover(),
    );
    let response = ui.interact(rect, id, egui::Sense::click());
    let check = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 4.0 + box_size / 2.0, rect.center().y),
        egui::vec2(box_size, box_size),
    );
    let painter = ui.painter();
    if on {
        painter.rect_filled(check, CornerRadius::same(3), ACCENT);
        painter.line_segment(
            [
                egui::pos2(check.left() + 2.5, check.center().y),
                egui::pos2(check.left() + 5.0, check.bottom() - 3.0),
            ],
            Stroke::new(1.5, ACCENT_TEXT),
        );
        painter.line_segment(
            [
                egui::pos2(check.left() + 5.0, check.bottom() - 3.0),
                egui::pos2(check.right() - 2.5, check.top() + 3.0),
            ],
            Stroke::new(1.5, ACCENT_TEXT),
        );
    } else {
        painter.rect_stroke(
            check,
            CornerRadius::same(3),
            Stroke::new(1.0, BORDER_CONTROL),
            egui::StrokeKind::Inside,
        );
    }
    painter.galley(
        egui::pos2(check.right() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        TEXT_SECONDARY,
    );
    if response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    let keyboard = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = response.clicked() || keyboard;
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label));
    ActionResponse {
        response,
        activated,
    }
}

/// Secondary action with a caller-supplied stable widget id.
pub fn secondary_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    height: f32,
    enabled: bool,
    gap: Color32,
) -> ActionResponse {
    secondary_action_sized(ui, id, label, 0.0, height, enabled, gap)
}

/// [`secondary_action`] at least `min_width` wide, its label centered.
pub fn secondary_action_sized(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    min_width: f32,
    height: f32,
    enabled: bool,
    gap: Color32,
) -> ActionResponse {
    filled_action(
        ui,
        id,
        label,
        egui::vec2(min_width, height),
        ButtonColors {
            rest: if enabled { BG_ELEVATED } else { BG_CARD },
            hover: if enabled { ACCENT_TINT } else { BG_CARD },
            pressed: BG_SELECTED,
            text: if enabled {
                TEXT_SECONDARY
            } else {
                TEXT_DISABLED
            },
            hover_text: TEXT_PRIMARY,
            stroke: Stroke::new(1.0, if enabled { BORDER_CONTROL } else { BORDER }),
            hover_stroke: Stroke::new(1.0, BORDER_CONTROL_HOVER),
        },
        gap,
        enabled,
    )
}

/// Borderless secondary action used by the folder picker.
pub fn quiet_secondary_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    height: f32,
    enabled: bool,
    gap: Color32,
) -> ActionResponse {
    filled_action(
        ui,
        id,
        label,
        egui::vec2(0.0, height),
        ButtonColors {
            rest: if enabled { BG_ELEVATED } else { BG_CARD },
            hover: if enabled { ACCENT_TINT } else { BG_CARD },
            pressed: BG_SELECTED,
            text: if enabled {
                TEXT_SECONDARY
            } else {
                TEXT_DISABLED
            },
            hover_text: TEXT_PRIMARY,
            stroke: Stroke::NONE,
            hover_stroke: Stroke::NONE,
        },
        gap,
        enabled,
    )
}

/// `size` is the least width and the height.
fn filled_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    size: egui::Vec2,
    colors: ButtonColors,
    gap: Color32,
    enabled: bool,
) -> ActionResponse {
    let font = FontId::proportional(BUTTON_SIZE);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), colors.text)
        .size()
        .x;
    let width = (text_width + 20.0).max(28.0).max(size.x);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, size.y.max(24.0)), egui::Sense::hover());
    let response = ui.interact(rect, id, egui::Sense::click());
    let hovered = enabled && response.hovered();
    let down = hovered && ui.ctx().input(|input| input.pointer.any_down());
    let fill = if !enabled {
        colors.rest
    } else if down {
        colors.pressed
    } else if hovered {
        colors.hover
    } else {
        colors.rest
    };
    let (text, outline) = colors.label_and_outline(hovered);
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        outline,
        StrokeKind::Inside,
    );
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, text);
    if enabled && response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), gap);
    }
    let keyboard = enabled
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let activated = enabled && (response.clicked() || keyboard);
    ActionResponse {
        response,
        activated,
    }
}

struct ButtonColors {
    rest: Color32,
    hover: Color32,
    pressed: Color32,
    text: Color32,
    hover_text: Color32,
    stroke: Stroke,
    hover_stroke: Stroke,
}

impl ButtonColors {
    /// The colors of the label and the outline.
    fn label_and_outline(&self, hovered: bool) -> (Color32, Stroke) {
        if hovered {
            (self.hover_text, self.hover_stroke)
        } else {
            (self.text, self.stroke)
        }
    }
}

fn filled_button(
    ui: &mut Ui,
    label: &str,
    height: f32,
    colors: ButtonColors,
    enabled: bool,
) -> egui::Response {
    let font = FontId::proportional(BUTTON_SIZE);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), colors.text)
        .size()
        .x;
    let width = (text_width + 20.0).max(28.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, height.max(24.0)), egui::Sense::hover());
    let hovered = enabled && ui.rect_contains_pointer(rect);
    let down = hovered && ui.ctx().input(|input| input.pointer.any_down());
    let fill = if !enabled {
        colors.rest
    } else if down {
        colors.pressed
    } else if hovered {
        colors.hover
    } else {
        colors.rest
    };
    let (text, outline) = colors.label_and_outline(hovered);
    ui.painter().rect(
        rect,
        CornerRadius::same(6),
        fill,
        outline,
        StrokeKind::Inside,
    );
    let mut builder = UiBuilder::new()
        .max_rect(rect)
        .layout(egui::Layout::centered_and_justified(
            egui::Direction::TopDown,
        ));
    if !enabled {
        builder = builder.disabled();
    }
    let mut child = ui.new_child(builder);
    let response = child.add(
        egui::Button::new(RichText::new(label).font(font).color(text))
            .frame(false)
            .min_size(rect.size()),
    );
    if enabled && response.has_focus() {
        paint_focus_ring(ui, rect, CornerRadius::same(6), BG_CARD);
    }
    response
}

/// A small opaque status/read-only pill.
pub fn pill(ui: &mut Ui, text: &str, color: Color32, tint: Color32, height: f32) -> egui::Response {
    let font = FontId::proportional(10.0);
    let text_width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color)
        .size()
        .x;
    let size = egui::vec2((text_width + 14.0).max(18.0), height.max(14.0));
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same((height / 2.0) as u8),
        tint,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let pos = rect.center() - galley.size() / 2.0;
    ui.painter().galley(pos, galley, color);
    response
}

// ── Theme installation ──────────────────────────────────────────────────────

/// Install the complete Calm Editor theme. Call once per context.
pub fn install(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.visuals = visuals();
        style.text_styles = text_styles();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 4.0);
        style.spacing.interact_size = egui::vec2(28.0, 26.0);
        style.spacing.window_margin = Margin::same(14);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.indent = 14.0;
        style.spacing.tooltip_width = 320.0;
        style.spacing.scroll = scroll_style();
        style.animation_time = 0.12;
    });
    crate::render::install_terminal_font(ctx);
    install_icon_loader(ctx);
}

/// Pixels per point at and above which text keeps egui's dark-mode coverage
/// curve. Retina and 150 %+ scaled displays sit here; 1x and 125 % do not.
pub const HIGH_DPI_PIXELS_PER_POINT: f32 = 1.5;

/// Coverage curve for light-on-dark text below [`HIGH_DPI_PIXELS_PER_POINT`].
///
/// `Gamma(0.8)` lifts mid coverage to ~0.57 instead of the default's 0.75, so
/// edge pixels stop thickening 1–2 px stems at 1x, while keeping enough lift
/// that gamma-space blending does not wash thin strokes out as linear would.
pub const LOW_DPI_TEXT_COLOR_TRANSFER: FontColorTransferFunction =
    FontColorTransferFunction::Gamma(0.8);

/// The text coverage curve for a display with `pixels_per_point`.
pub fn text_color_transfer(pixels_per_point: f32) -> FontColorTransferFunction {
    if pixels_per_point < HIGH_DPI_PIXELS_PER_POINT {
        LOW_DPI_TEXT_COLOR_TRANSFER
    } else {
        FontColorTransferFunction::DARK_MODE_DEFAULT
    }
}

/// Match the text coverage curve to the window's current pixels per point.
/// Call every frame; the style is only written when the curve changes, which
/// rebuilds the font atlas on the next pass.
pub fn sync_text_color_transfer(ctx: &egui::Context) {
    let wanted = text_color_transfer(ctx.pixels_per_point());
    if ctx
        .global_style()
        .visuals
        .text_options
        .color_transfer_function
        == wanted
    {
        return;
    }
    ctx.all_styles_mut(|style| {
        style.visuals.text_options.color_transfer_function = wanted;
    });
    ctx.request_repaint();
}

/// Install the SVG loader that decodes the embedded Explorer icons, once per
/// context.
///
/// Only [`SvgLoader`] is added. No file, HTTP, or raster loader is installed,
/// so icon bytes come only from the embedded vendored assets.
fn install_icon_loader(ctx: &egui::Context) {
    if !ctx.is_loader_installed(SvgLoader::ID) {
        ctx.add_image_loader(Arc::new(SvgLoader::default()));
    }
}

/// Dark visuals for the contract.
pub fn visuals() -> Visuals {
    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(TEXT_TERTIARY);
    visuals.weak_text_alpha = 1.0;
    visuals.panel_fill = Color32::TRANSPARENT;
    visuals.window_fill = BG_CARD;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.window_shadow = SHADOW_FLOAT;
    visuals.menu_corner_radius = CornerRadius::same(6);
    visuals.popup_shadow = SHADOW_POPUP;
    visuals.extreme_bg_color = BG_DEEP;
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.code_bg_color = BG_DEEP;
    visuals.warn_fg_color = WARNING;
    visuals.error_fg_color = ERROR;
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = BG_SELECTED;
    visuals.selection.stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.window_highlight_topmost = false;
    visuals.striped = false;
    visuals.indent_has_left_vline = false;
    visuals.widgets = Widgets {
        noninteractive: WidgetVisuals {
            bg_fill: BG_CARD,
            weak_bg_fill: BG_CARD,
            bg_stroke: Stroke::new(1.0, BORDER),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, TEXT_SECONDARY),
            expansion: 0.0,
        },
        inactive: WidgetVisuals {
            bg_fill: SCROLL_THUMB,
            weak_bg_fill: BG_ELEVATED,
            bg_stroke: Stroke::new(1.0, BORDER_CONTROL),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, TEXT_SECONDARY),
            expansion: 0.0,
        },
        hovered: WidgetVisuals {
            bg_fill: SCROLL_THUMB_HOVER,
            weak_bg_fill: ACCENT_TINT,
            bg_stroke: Stroke::new(1.0, BORDER_CONTROL_HOVER),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, TEXT_PRIMARY),
            expansion: 0.0,
        },
        active: WidgetVisuals {
            bg_fill: SCROLL_THUMB_HOVER,
            weak_bg_fill: BG_SELECTED,
            bg_stroke: Stroke::new(2.0, FOCUS),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, TEXT_PRIMARY),
            expansion: 0.0,
        },
        open: WidgetVisuals {
            bg_fill: BG_SELECTED,
            weak_bg_fill: BG_SELECTED,
            bg_stroke: Stroke::new(1.0, BORDER_CONTROL),
            corner_radius: CornerRadius::same(6),
            fg_stroke: Stroke::new(1.0, TEXT_PRIMARY),
            expansion: 0.0,
        },
    };
    visuals
}

/// Standard text styles. No style is below 10px.
pub fn text_styles() -> BTreeMap<TextStyle, FontId> {
    BTreeMap::from([
        (TextStyle::Small, FontId::proportional(SMALL_SIZE)),
        (TextStyle::Body, FontId::proportional(BODY_SIZE)),
        (TextStyle::Button, FontId::proportional(BUTTON_SIZE)),
        (TextStyle::Heading, FontId::proportional(20.0)),
        (TextStyle::Monospace, FontId::monospace(MONO_SIZE)),
    ])
}

/// Floating overlay scrollbars that stay hidden at rest and fade in on hover.
///
/// The bars allocate zero width, so content never reflows when one appears.
pub fn scroll_style() -> egui::style::ScrollStyle {
    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 8.0;
    scroll.floating_width = 3.0;
    scroll.floating_allocated_width = 0.0;
    scroll.handle_min_length = 24.0;
    scroll.bar_inner_margin = 2.0;
    scroll.bar_outer_margin = 0.0;
    scroll.foreground_color = false;
    scroll.dormant_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.35;
    scroll.dormant_handle_opacity = 0.0;
    scroll.active_handle_opacity = 0.60;
    scroll.interact_handle_opacity = 1.0;
    scroll
}

/// Native clear color. The alpha is one when transparency is disabled.
///
/// This is the default in-app-glass clear color; callers that have a native
/// backdrop status should use [`clear_color_with_native`].
pub fn clear_color() -> [f32; 4] {
    clear_color_with_native(false)
}

/// Clear color for a window, accounting for a running native backdrop.
///
/// With native vibrancy/Acrylic active the lower alpha (135 instead of 215) lets
/// the OS material show through. Without it, the darker fallback alpha keeps
/// the in-app glass readable even when the compositor ignores transparency.
pub fn clear_color_with_native(native_backdrop: bool) -> [f32; 4] {
    if !TRANSLUCENT_WINDOW {
        return BG_CLEAR_SOLID.to_normalized_gamma_f32();
    }
    if native_backdrop {
        BG_CLEAR_NATIVE.to_normalized_gamma_f32()
    } else {
        BG_CLEAR.to_normalized_gamma_f32()
    }
}

/// Terminal palette from the contract.
pub fn terminal_palette() -> crate::render::GridPalette {
    crate::render::GridPalette {
        background: TERMINAL_BACKGROUND,
        foreground: TERMINAL_FOREGROUND,
        cursor: TERMINAL_CURSOR,
        selection_background: TERMINAL_SELECTION_BACKGROUND,
        selection_foreground: TERMINAL_SELECTION_FOREGROUND,
        ansi: {
            let mut ansi = crate::render::GridPalette::default().ansi;
            ansi[8] = TERMINAL_BRIGHT_BLACK;
            ansi
        },
    }
}

/// Truncate a string to `max` characters, appending an ellipsis.
pub fn truncate_end(text: &str, max: usize) -> String {
    crate::session_map::truncate_end(text, max)
}

/// Truncate a file name in the middle with an ellipsis.
pub fn truncate_middle(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    if max == 1 {
        return "…".to_owned();
    }
    let head = (max - 1) / 2;
    let tail = max - 1 - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

/// Human-readable size for preview metadata.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KIB {
        format!("{bytes} B")
    } else if value < KIB * 1024.0 {
        format!("{:.1} KB", value / KIB)
    } else {
        format!("{:.1} MB", value / (KIB * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_faster_of_two_motions_sets_the_frames_in_any_order() {
        let [fast, slow] = [50, 66].map(std::time::Duration::from_millis);
        for order in [[fast, slow], [slow, fast]] {
            let ctx = egui::Context::default();
            let frame = |moves: &[std::time::Duration]| {
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    for apart in moves {
                        keep_moving(ui.ctx(), *apart);
                    }
                });
                out.textures_delta.clear();
            };
            for _ in 0..3 {
                frame(&order);
                assert_eq!(shared_frames(&ctx), Some(fast));
            }
            // The slower one alone has its own pace again.
            frame(&[slow]);
            frame(&[slow]);
            assert_eq!(shared_frames(&ctx), Some(slow));
            for _ in 0..3 {
                frame(&[]);
            }
            assert_eq!(shared_frames(&ctx), None);
        }
    }

    /// The card fill and its border share one rect and radius, and the header
    /// layer on top never passes the border's curve at the top corners.
    #[test]
    fn explorer_glass_layers_stay_inside_the_border() {
        fn rects(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Rect(rect) => out.push(rect.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| rects(shape, out)),
                _ => {}
            }
        }
        for (width, height) in [(1280.0, 800.0), (600.0, 400.0)] {
            let layout = Layout::for_window(width, height);
            for native in [false, true] {
                let card =
                    egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(260.0, 300.0));
                let header = egui::Rect::from_min_size(
                    card.min,
                    egui::vec2(card.width(), layout.card_header_height),
                );
                let ctx = egui::Context::default();
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    paint_glass_card(ui.painter(), card, &layout, native);
                    paint_glass_card_header(ui, header, &layout, native);
                });
                output.textures_delta.clear();
                let mut shapes = Vec::new();
                for clipped in &output.shapes {
                    rects(&clipped.shape, &mut shapes);
                }
                let find = |fill| {
                    shapes
                        .iter()
                        .find(|shape| shape.fill == fill)
                        .unwrap_or_else(|| panic!("a {fill:?} fill"))
                };
                let shadow = find(GLASS_SHADOW);
                assert_eq!(shadow.rect.left(), card.left());
                assert_eq!(shadow.rect.right(), card.right());
                assert_eq!(shadow.rect.top(), card.top());
                assert_eq!(shadow.rect.bottom(), card.bottom() + 2.0);
                assert_eq!(shadow.corner_radius, CornerRadius::same(layout.card_radius));
                let body = find(explorer_card_glass(native));
                assert_eq!(body.rect, card);
                assert_eq!(body.corner_radius, CornerRadius::same(layout.card_radius));
                assert_eq!(body.stroke.width, 1.0);
                let top = find(explorer_header_glass(native));
                assert!(
                    card.shrink2(egui::vec2(0.5, 0.0)).contains_rect(top.rect),
                    "header fill {:?} stays inside the card {card:?}",
                    top.rect
                );
                assert!(top.corner_radius.nw < layout.card_radius);
                assert!(top.corner_radius.ne < layout.card_radius);
            }
        }
    }

    #[test]
    fn disclosure_chevron_is_a_thin_stroked_open_polyline() {
        let center = egui::pos2(40.0, 20.0);
        for (expanded, tip) in [(false, egui::vec2(2.0, 0.0)), (true, egui::vec2(0.0, 2.0))] {
            let shapes = disclosure_shapes(center, expanded, TEXT_TERTIARY);
            let paths: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match shape {
                    egui::Shape::Path(path) => Some(path),
                    _ => None,
                })
                .collect();
            assert_eq!(paths.len(), 1, "one polyline");
            let path = paths[0];
            assert!(!path.closed, "open polyline");
            assert_eq!(path.fill, Color32::TRANSPARENT, "no fill");
            assert_eq!(path.points.len(), 3);
            assert!((path.stroke.width - DISCLOSURE_STROKE).abs() < f32::EPSILON);
            assert!((1.0..=1.5).contains(&DISCLOSURE_STROKE));
            assert_eq!(
                path.stroke.color,
                egui::epaint::ColorMode::Solid(TEXT_TERTIARY)
            );
            // Tip points right when collapsed, down when expanded.
            assert_eq!(path.points[1], center + tip);
            let rect = egui::Rect::from_points(&path.points);
            let (tall, deep) = if expanded {
                (rect.width(), rect.height())
            } else {
                (rect.height(), rect.width())
            };
            assert!((tall - 8.0).abs() < 0.01, "about 8px tall: {tall}");
            assert!((deep - 4.0).abs() < 0.01, "about 4px deep: {deep}");
            assert!((rect.center() - center).length() < 0.01, "centered");
            // Round caps: a filled dot of half the stroke at each end only.
            let caps: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match shape {
                    egui::Shape::Circle(circle) => Some(circle),
                    _ => None,
                })
                .collect();
            assert_eq!(caps.len(), 2);
            for cap in caps {
                assert!((cap.radius - DISCLOSURE_STROKE / 2.0).abs() < f32::EPSILON);
                assert_eq!(cap.fill, TEXT_TERTIARY);
                assert!(cap.center == path.points[0] || cap.center == path.points[2]);
            }
            assert!(
                shapes
                    .iter()
                    .all(|shape| matches!(shape, egui::Shape::Path(_) | egui::Shape::Circle(_))),
                "no filled polygon"
            );
        }
        let hovered = disclosure_shapes(center, false, TEXT_SECONDARY);
        assert!(hovered.iter().any(|shape| matches!(
            shape,
            egui::Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(TEXT_SECONDARY)
        )));
    }

    #[test]
    fn host_status_glyphs_differ_in_shape_not_only_color() {
        use HostStatusGlyph::*;
        let center = egui::pos2(10.0, 10.0);
        let signature = |status| {
            host_status_shapes(center, status, BG_CARD)
                .iter()
                .skip(1)
                .map(|shape| match shape {
                    egui::Shape::Circle(circle) if circle.fill == Color32::TRANSPARENT => "ring",
                    egui::Shape::Circle(_) => "dot",
                    egui::Shape::Path(path) if path.points.len() == 4 => "diamond",
                    egui::Shape::Path(_) => "triangle",
                    egui::Shape::Rect(_) => "bar",
                    _ => "other",
                })
                .collect::<Vec<_>>()
                .join("+")
        };
        let all = [
            NotConnected,
            Connecting,
            Connected,
            ApprovalNeeded,
            Cancelled,
            Failed,
        ];
        let shapes: Vec<String> = all.iter().map(|status| signature(*status)).collect();
        for (index, shape) in shapes.iter().enumerate() {
            assert!(
                !shapes[index + 1..].contains(shape),
                "{:?} shares its shape {shape}",
                all[index]
            );
        }
    }

    #[test]
    fn tokens_match_the_contract() {
        assert_eq!(BG_CARD, Color32::from_rgb(0x17, 0x1A, 0x20));
        assert_eq!(ACCENT, Color32::from_rgb(0x8B, 0xD5, 0xA7));
        assert_eq!(ACCENT_HOVER, Color32::from_rgb(0xA3, 0xE3, 0xBA));
        assert_eq!(ACCENT_PRESSED, Color32::from_rgb(0x72, 0xBF, 0x8E));
        assert_eq!(ACCENT_TEXT, Color32::from_rgb(0x08, 0x14, 0x0D));
        assert_eq!(ACCENT_TINT, Color32::from_rgb(0x26, 0x35, 0x2C));
        assert_eq!(FOCUS, Color32::from_rgb(0xB8, 0xF0, 0xC9));
        assert_eq!(SUCCESS, Color32::from_rgb(0x4F, 0xCF, 0xA8));
        assert_eq!(
            BG_TERMINAL_GLASS,
            Color32::from_rgba_unmultiplied_const(11, 13, 16, 160)
        );
        assert_eq!(TERMINAL_BACKGROUND, [0x0B, 0x0D, 0x10]);
        assert_eq!(TERMINAL_BRIGHT_BLACK, [0x70, 0x7B, 0x8E]);
    }

    #[test]
    fn text_color_transfer_lightens_only_below_high_dpi() {
        for ppp in [1.0, 1.25, 1.49] {
            assert_eq!(text_color_transfer(ppp), LOW_DPI_TEXT_COLOR_TRANSFER);
        }
        for ppp in [HIGH_DPI_PIXELS_PER_POINT, 1.75, 2.0, 3.0] {
            assert_eq!(
                text_color_transfer(ppp),
                FontColorTransferFunction::DARK_MODE_DEFAULT
            );
        }
        let default = FontColorTransferFunction::DARK_MODE_DEFAULT;
        for coverage in [0.25, 0.5, 0.75] {
            assert!(
                LOW_DPI_TEXT_COLOR_TRANSFER.alpha_from_coverage(coverage)
                    < default.alpha_from_coverage(coverage),
                "low-DPI curve must be lighter at coverage {coverage}"
            );
        }
    }

    #[test]
    fn sync_text_color_transfer_follows_pixels_per_point() {
        let ctx = egui::Context::default();
        install(&ctx);
        for (ppp, wanted) in [
            (1.0, LOW_DPI_TEXT_COLOR_TRANSFER),
            (2.0, FontColorTransferFunction::DARK_MODE_DEFAULT),
            (1.25, LOW_DPI_TEXT_COLOR_TRANSFER),
        ] {
            let input = egui::RawInput {
                viewports: std::iter::once((
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo {
                        native_pixels_per_point: Some(ppp),
                        ..Default::default()
                    },
                ))
                .collect(),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| sync_text_color_transfer(ui.ctx()));
            output.textures_delta.clear();
            assert_eq!(
                ctx.global_style()
                    .visuals
                    .text_options
                    .color_transfer_function,
                wanted
            );
            // Steady state: an unchanged curve leaves the style untouched.
            let before = ctx.global_style();
            sync_text_color_transfer(&ctx);
            assert!(Arc::ptr_eq(&before, &ctx.global_style()));
        }
    }

    #[test]
    fn mint_accent_stays_distinct_from_semantic_status() {
        let accent = ACCENT.to_srgba_unmultiplied();
        assert!(
            accent[1] > accent[0] && accent[1] > accent[2],
            "accent must be a calm green: {accent:?}"
        );
        assert_ne!(ACCENT, SUCCESS, "success must not reuse the accent tone");
        let success = SUCCESS.to_srgba_unmultiplied();
        assert!(
            success[1] > success[2] && success[2] > success[0],
            "success must stay a cool teal distinct from the mint accent: {success:?}"
        );
        assert_ne!(ACCENT, WARNING, "warning must not reuse the accent tone");
        assert_ne!(ACCENT, ERROR, "error must not reuse the accent tone");
        assert_ne!(ACCENT, INFO, "info must not reuse the accent tone");
    }

    #[test]
    fn splitter_fade_helper_is_bounded_and_discreet() {
        assert!((SPLITTER_FADE_TIME - 0.14).abs() < f32::EPSILON);
        assert!(splitter_opacity(0.0, false).abs() < f32::EPSILON);
        assert!((splitter_opacity(1.0, false) - SPLITTER_HOVER_OPACITY).abs() < f32::EPSILON);
        assert!((splitter_opacity(1.0, true) - SPLITTER_DRAG_OPACITY).abs() < f32::EPSILON);
        assert_eq!(splitter_tone(false), BORDER_CONTROL);
        assert_eq!(splitter_tone(true), ACCENT);

        let hover_line = splitter_capsule_color(1.0, false).to_srgba_unmultiplied();
        let border = BORDER_CONTROL.to_srgba_unmultiplied();
        assert!(hover_line[..3]
            .iter()
            .zip(&border[..3])
            .all(|(actual, expected)| actual.abs_diff(*expected) <= 1));
        assert!(hover_line[3] > 0 && hover_line[3] < 255);
        let drag_line = splitter_capsule_color(1.0, true).to_srgba_unmultiplied();
        let accent = ACCENT.to_srgba_unmultiplied();
        assert!(drag_line[..3]
            .iter()
            .zip(&accent[..3])
            .all(|(actual, expected)| actual.abs_diff(*expected) <= 1));
        assert!(drag_line[3] > 0 && drag_line[3] < 255);
    }

    #[test]
    fn splitter_capsule_fits_inside_the_pane_gap() {
        for (width, height) in [(1280.0, 800.0), (720.0, 480.0)] {
            let layout = Layout::for_window(width, height);
            assert_eq!(layout.pane_gap, 4.0);
            let capsule = splitter_capsule_rect(egui::pos2(100.0, 300.0));
            assert_eq!(capsule.size(), egui::vec2(2.0, 32.0));
            assert!(capsule.width() < layout.pane_gap);
            assert!(SPLITTER_HIT_WIDTH >= layout.pane_gap + 2.0);
        }
    }

    #[test]
    fn glass_tokens_are_translucent_and_tonal() {
        for (glass, opaque, alpha) in [
            (BG_CARD_GLASS, BG_CARD, 188),
            (BG_HEADER_GLASS, BG_HEADER, 194),
        ] {
            let [r, g, b, a] = glass.to_srgba_unmultiplied();
            let [opaque_r, opaque_g, opaque_b, _] = opaque.to_srgba_unmultiplied();
            assert!(
                r.abs_diff(opaque_r) <= 1 && g.abs_diff(opaque_g) <= 1 && b.abs_diff(opaque_b) <= 1,
                "glass tint must match the opaque tone within premultiplied rounding: {glass:?}"
            );
            assert_eq!(
                a, alpha,
                "glass alpha must match the contract value: {glass:?}"
            );
        }

        let terminal_glass = BG_TERMINAL_GLASS.to_srgba_unmultiplied();
        let terminal = BG_TERMINAL.to_srgba_unmultiplied();
        assert!(
            terminal_glass[..3]
                .iter()
                .zip(&terminal[..3])
                .all(|(actual, expected)| actual.abs_diff(*expected) <= 1),
            "terminal glass must preserve the BG_TERMINAL RGB: {terminal_glass:?} vs {terminal:?}"
        );
        assert_eq!(terminal_glass[3], 160);
        for (native, alpha) in [(false, 188), (true, 160)] {
            let chat = chat_surface(native).to_srgba_unmultiplied();
            let same = chat[..3].iter().zip(&terminal[..3]);
            assert!(same
                .into_iter()
                .all(|(one, other)| one.abs_diff(*other) <= 1));
            assert_eq!(chat[3], alpha);
        }
        assert_eq!(terminal_surface(false), BG_TERMINAL_GLASS);
        assert_eq!(terminal_surface(true), BG_TERMINAL);
        let layout = Layout::for_window(1280.0, 800.0);
        assert_eq!(terminal_frame(&layout, false).fill, BG_TERMINAL_GLASS);
        assert_eq!(terminal_frame(&layout, true).fill, BG_TERMINAL);
        assert!(
            BG_CLEAR_NATIVE.a() < BG_TERMINAL_GLASS.a()
                && BG_TERMINAL_GLASS.a() < BG_CARD_GLASS.a()
                && BG_CARD_GLASS.a() < BG_HEADER_GLASS.a()
                && BG_HEADER_GLASS.a() < BG_CLEAR.a(),
            "the documented alpha order must hold"
        );
        assert!(GLASS_HIGHLIGHT.a() < 20);
        assert!(GLASS_SHADOW.a() < 80);
    }

    #[test]
    fn explorer_glass_selects_native_or_fallback_tokens() {
        assert_eq!(explorer_card_glass(true), BG_CARD_GLASS_NATIVE);
        assert_eq!(explorer_card_glass(false), BG_CARD_GLASS);
        assert_eq!(explorer_header_glass(true), BG_HEADER_GLASS_NATIVE);
        assert_eq!(explorer_header_glass(false), BG_HEADER_GLASS);

        assert_eq!(
            BG_CARD_GLASS_NATIVE,
            Color32::from_rgba_unmultiplied_const(23, 26, 32, 24)
        );
        assert_eq!(
            BG_CARD_GLASS,
            Color32::from_rgba_unmultiplied_const(23, 26, 32, 188)
        );
        assert_eq!(
            BG_HEADER_GLASS_NATIVE,
            Color32::from_rgba_unmultiplied_const(20, 23, 28, 32)
        );
        assert_eq!(
            BG_HEADER_GLASS,
            Color32::from_rgba_unmultiplied_const(20, 23, 28, 194)
        );
        assert!(BG_CARD_GLASS_NATIVE.a() < BG_HEADER_GLASS_NATIVE.a());
        assert!(BG_CARD_GLASS.a() < BG_HEADER_GLASS.a());
    }

    #[test]
    fn fallback_explorer_glass_text_meets_aa_over_bright_desktop() {
        fn composite(over: Color32, under: [f32; 3]) -> [f32; 3] {
            let [r, g, b, a] = over.to_srgba_unmultiplied();
            let alpha = f32::from(a) / 255.0;
            [
                f32::from(r) / 255.0 * alpha + under[0] * (1.0 - alpha),
                f32::from(g) / 255.0 * alpha + under[1] * (1.0 - alpha),
                f32::from(b) / 255.0 * alpha + under[2] * (1.0 - alpha),
            ]
        }
        fn linear(channel: f32) -> f32 {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        }
        fn luminance(rgb: [f32; 3]) -> f32 {
            0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
        }
        fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            let (hi, lo) = if a > b { (a, b) } else { (b, a) };
            (hi + 0.05) / (lo + 0.05)
        }
        fn text_color(color: Color32) -> [f32; 3] {
            let [r, g, b, _] = color.to_srgba_unmultiplied();
            [
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
            ]
        }

        let clear = composite(BG_CLEAR, [1.0, 1.0, 1.0]);
        let card = composite(BG_CARD_GLASS, clear);
        let header = composite(BG_HEADER_GLASS, clear);
        for (name, color) in [
            ("primary", TEXT_PRIMARY),
            ("secondary", TEXT_SECONDARY),
            ("tertiary", TEXT_TERTIARY),
        ] {
            let ratio = contrast(text_color(color), card);
            assert!(
                ratio >= 4.5,
                "{name} text on fallback Explorer card must meet 4.5:1, got {ratio:.2}"
            );
            let ratio = contrast(text_color(color), header);
            assert!(
                ratio >= 4.5,
                "{name} text on fallback Explorer header must meet 4.5:1, got {ratio:.2}"
            );
        }
    }

    /// WCAG contrast helpers over sRGB [0, 1] channels.
    fn srgb(color: [u8; 3]) -> [f32; 3] {
        color.map(|channel| f32::from(channel) / 255.0)
    }

    fn srgb_of(color: Color32) -> [f32; 3] {
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        srgb([r, g, b])
    }

    fn over(top: Color32, under: [f32; 3]) -> [f32; 3] {
        let alpha = f32::from(top.to_srgba_unmultiplied()[3]) / 255.0;
        let top = srgb_of(top);
        [0, 1, 2].map(|i| top[i] * alpha + under[i] * (1.0 - alpha))
    }

    fn contrast_ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
        fn luminance(rgb: [f32; 3]) -> f32 {
            let linear = |c: f32| {
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
        }
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The Open workspace card shares the explorer's fallback glass pair; its
    /// text keeps AA over a bright composited desktop without native blur.
    /// Notices keep their own opaque tint, also checked here.
    #[test]
    fn open_workspace_fallback_glass_text_meets_aa_over_bright_desktop() {
        let clear = over(BG_CLEAR, [1.0, 1.0, 1.0]);
        let card = over(explorer_card_glass(false), clear);
        let header = over(explorer_header_glass(false), clear);
        assert_eq!(explorer_card_glass(false), BG_CARD_GLASS);
        assert_eq!(explorer_header_glass(false), BG_HEADER_GLASS);
        let mut failures = Vec::new();
        for (name, text, surface, floor) in [
            ("primary / card glass", TEXT_PRIMARY, card, 4.5),
            ("secondary / card glass", TEXT_SECONDARY, card, 4.5),
            (
                "tertiary (launch label, meta) / card glass",
                TEXT_TERTIARY,
                card,
                4.5,
            ),
            ("error / card glass", ERROR, card, 4.5),
            ("primary / header glass", TEXT_PRIMARY, header, 4.5),
            ("secondary / header glass", TEXT_SECONDARY, header, 4.5),
            (
                "tertiary (version) / header glass",
                TEXT_TERTIARY,
                header,
                4.5,
            ),
            ("error notice / error tint", ERROR, srgb_of(ERROR_TINT), 4.5),
            (
                "tertiary report / opaque panel",
                TEXT_TERTIARY,
                srgb_of(BG_HEADER),
                4.5,
            ),
        ] {
            let ratio = contrast_ratio(srgb_of(text), surface);
            if ratio < floor {
                failures.push(format!("{name}: {ratio:.2} < {floor}"));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    /// The documented opaque reading-surface pairs (Calm Editor accessibility
    /// table) hold at or above their documented ratio and their AA floor:
    /// 4.5:1 for text, 3:1 for the control boundary.
    #[test]
    fn opaque_reading_surface_pairs_meet_the_documented_ratios() {
        let palette = terminal_palette();
        let ansi_red = palette.ansi[1];
        let pairs = [
            (
                "primary / card",
                srgb_of(TEXT_PRIMARY),
                srgb_of(BG_CARD),
                14.21,
                4.5,
            ),
            (
                "secondary / card",
                srgb_of(TEXT_SECONDARY),
                srgb_of(BG_CARD),
                9.73,
                4.5,
            ),
            (
                "tertiary / card",
                srgb_of(TEXT_TERTIARY),
                srgb_of(BG_CARD),
                6.78,
                4.5,
            ),
            (
                "tertiary / chrome",
                srgb_of(TEXT_TERTIARY),
                srgb_of(BG_CHROME),
                6.90,
                4.5,
            ),
            (
                "accent / card",
                srgb_of(ACCENT),
                srgb_of(BG_CARD),
                10.10,
                4.5,
            ),
            (
                "accent text / accent",
                srgb_of(ACCENT_TEXT),
                srgb_of(ACCENT),
                10.91,
                4.5,
            ),
            (
                "success / tint",
                srgb_of(SUCCESS),
                srgb_of(SUCCESS_TINT),
                7.12,
                4.5,
            ),
            (
                "warning / tint",
                srgb_of(WARNING),
                srgb_of(WARNING_TINT),
                7.54,
                4.5,
            ),
            (
                "error / tint",
                srgb_of(ERROR),
                srgb_of(ERROR_TINT),
                5.73,
                4.5,
            ),
            ("info / tint", srgb_of(INFO), srgb_of(INFO_TINT), 6.74, 4.5),
            (
                "primary / info band",
                srgb_of(TEXT_PRIMARY),
                srgb_of(INFO_BAND),
                8.47,
                4.5,
            ),
            (
                "info / info band",
                srgb_of(INFO),
                srgb_of(INFO_BAND),
                5.04,
                4.5,
            ),
            ("focus / card", srgb_of(FOCUS), srgb_of(BG_CARD), 13.56, 3.0),
            (
                "selected tab primary",
                srgb_of(TEXT_PRIMARY),
                srgb_of(BG_TAB_SELECTED),
                13.10,
                4.5,
            ),
            (
                "hover tab primary",
                srgb_of(TEXT_PRIMARY),
                srgb_of(BG_TAB_HOVER),
                14.13,
                4.5,
            ),
            (
                "terminal fg / bg",
                srgb(palette.foreground),
                srgb(palette.background),
                14.15,
                4.5,
            ),
            (
                "terminal selection",
                srgb(palette.selection_foreground),
                srgb(palette.selection_background),
                11.47,
                4.5,
            ),
            (
                "ANSI red / terminal",
                srgb(ansi_red),
                srgb(palette.background),
                8.06,
                4.5,
            ),
            (
                "ANSI bright black adjusted / terminal",
                srgb(palette.ansi[8]),
                srgb(palette.background),
                4.55,
                4.5,
            ),
            (
                "control border / card",
                srgb_of(BORDER_CONTROL),
                srgb_of(BG_CARD),
                314.0 / 100.0,
                3.0,
            ),
        ];
        let mut failures = Vec::new();
        for (name, text, surface, documented, floor) in pairs {
            let ratio = contrast_ratio(text, surface);
            if ratio + 0.01 < documented || ratio < floor {
                failures.push(format!(
                    "{name}: {ratio:.2} (documented {documented}, floor {floor})"
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
        // Card edges are decorative; the control boundary is BORDER_CONTROL.
        assert!(contrast_ratio(srgb_of(BORDER), srgb_of(BG_CARD)) < 3.0);
    }

    #[test]
    fn inactive_header_tokens_use_the_documented_opacity() {
        let tab = inactive_tab_text().to_srgba_unmultiplied();
        let icon = inactive_icon_color().to_srgba_unmultiplied();
        let tab_base = TEXT_SECONDARY.to_srgba_unmultiplied();
        let icon_base = TEXT_TERTIARY.to_srgba_unmultiplied();
        assert!((TAB_INACTIVE_OPACITY - 0.72).abs() < f32::EPSILON);
        assert!((ICON_INACTIVE_OPACITY - 0.80).abs() < f32::EPSILON);
        assert!(
            tab[0].abs_diff(tab_base[0]) <= 1
                && tab[1].abs_diff(tab_base[1]) <= 1
                && tab[2].abs_diff(tab_base[2]) <= 1,
            "inactive tab tone must preserve the secondary hue: {tab:?} vs {tab_base:?}"
        );
        assert!(
            icon[0].abs_diff(icon_base[0]) <= 1
                && icon[1].abs_diff(icon_base[1]) <= 1
                && icon[2].abs_diff(icon_base[2]) <= 1,
            "inactive icon tone must preserve the tertiary hue: {icon:?} vs {icon_base:?}"
        );
        assert!(tab[3] < tab_base[3]);
        assert!(icon[3] < icon_base[3]);
    }

    #[test]
    fn idle_workspace_tab_token_is_translucent_black() {
        let [r, g, b, a] = BG_TAB_IDLE.to_srgba_unmultiplied();
        assert_eq!([r, g, b], [0, 0, 0]);
        assert_eq!(
            a, 84,
            "idle tab fill must stay the documented translucent black"
        );
        assert!(a > 0 && a < 255, "idle tab fill must be translucent: {a}");
        assert_eq!(BG_TAB_HOVER, Color32::from_rgb(0x15, 0x1C, 0x18));
        assert_eq!(BG_TAB_SELECTED, Color32::from_rgb(0x1B, 0x23, 0x1F));
        for (name, tone) in [("hover", BG_TAB_HOVER), ("selected", BG_TAB_SELECTED)] {
            let [r, g, b, a] = tone.to_srgba_unmultiplied();
            assert_eq!(a, 255, "{name} workspace tab must be opaque");
            assert!(
                g >= r && g >= b,
                "{name} workspace tab must keep a green-gray undertone: {tone:?}"
            );
        }
        let hover: u16 =
            BG_TAB_HOVER.r() as u16 + BG_TAB_HOVER.g() as u16 + BG_TAB_HOVER.b() as u16;
        let selected: u16 =
            BG_TAB_SELECTED.r() as u16 + BG_TAB_SELECTED.g() as u16 + BG_TAB_SELECTED.b() as u16;
        assert!(
            selected > hover,
            "selected tab must be a luminance step above hover"
        );
        let stroke = workspace_tab_stroke();
        assert_eq!(stroke.width, 1.0);
        let [r, g, b, a] = stroke.color.to_srgba_unmultiplied();
        let selected = BG_TAB_SELECTED.to_srgba_unmultiplied();
        assert!(
            a > 64 && a < 255,
            "workspace-tab stroke must be stronger than alpha 64 and still not opaque"
        );
        assert_eq!(a, WORKSPACE_TAB_STROKE_ALPHA);
        assert!(
            selected[0] > WORKSPACE_TAB_STROKE_DARKEN
                && selected[1] > WORKSPACE_TAB_STROKE_DARKEN
                && selected[2] > WORKSPACE_TAB_STROKE_DARKEN,
            "darkening the selected fill must not clamp to black"
        );
        assert_eq!(
            stroke.color,
            Color32::from_rgba_unmultiplied(
                selected[0] - WORKSPACE_TAB_STROKE_DARKEN,
                selected[1] - WORKSPACE_TAB_STROKE_DARKEN,
                selected[2] - WORKSPACE_TAB_STROKE_DARKEN,
                WORKSPACE_TAB_STROKE_ALPHA,
            )
        );
        assert_ne!(
            (r, g, b),
            (39, 47, 43),
            "the previous lighter stroke must not return"
        );
        assert_ne!(stroke.color, Color32::from_rgb(0x2B, 0x33, 0x2F));
        assert!(
            g >= r && g >= b,
            "workspace-tab stroke must keep the tab green-gray family: {stroke:?}"
        );
        assert!(r.abs_diff(selected[0] - WORKSPACE_TAB_STROKE_DARKEN) <= 1);
        assert_ne!(stroke.color, ACCENT);
        assert_ne!(stroke.color, FOCUS);
        assert_ne!(stroke.color, BORDER);
        assert_ne!(stroke.color, BORDER_CONTROL);
    }

    #[test]
    fn scroll_style_is_floating_and_hidden_at_rest() {
        let style = scroll_style();
        assert!(style.floating);
        assert_eq!(style.allocated_width(), 0.0);
        assert_eq!(style.dormant_handle_opacity, 0.0);
        assert_eq!(style.dormant_background_opacity, 0.0);
        assert!(style.active_handle_opacity > 0.0);
        assert!(style.interact_handle_opacity >= style.active_handle_opacity);
        assert!(style.bar_width > style.floating_width);
        assert!(style.handle_min_length >= 24.0);
        assert!(!style.foreground_color);
        assert_eq!(visuals().widgets.inactive.bg_fill, SCROLL_THUMB);
        assert_eq!(visuals().widgets.hovered.bg_fill, SCROLL_THUMB_HOVER);
        assert_eq!(visuals().widgets.active.bg_fill, SCROLL_THUMB_HOVER);
    }

    #[test]
    fn wordmark_job_has_accent_initial_and_primary_rest() {
        let job = wordmark_job();
        assert_eq!(job.text, WORDMARK);
        assert_eq!(job.sections.len(), 2);
        let first = job.sections[0].byte_range.clone();
        let second = job.sections[1].byte_range.clone();
        assert_eq!(&job.text[first.start.0..first.end.0], "M");
        assert_eq!(&job.text[second.start.0..second.end.0], "ADE");
        assert_eq!(job.sections[0].format.color, ACCENT);
        assert_eq!(job.sections[1].format.color, TEXT_PRIMARY);
        assert_eq!(
            job.sections[0].format.font_id,
            FontId::monospace(WORDMARK_SIZE)
        );
        assert!(
            (job.sections[0].format.extra_letter_spacing - WORDMARK_SPACING).abs() < f32::EPSILON
        );
    }

    #[test]
    fn wordmark_galley_is_cached_per_context() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut first = None;
        let mut second = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            first = Some(wordmark_galley(ui));
            second = Some(wordmark_galley(ui));
        });
        output.textures_delta.clear();
        assert!(std::sync::Arc::ptr_eq(
            first.as_ref().unwrap(),
            second.as_ref().unwrap()
        ));
    }

    #[test]
    fn wordmark_galley_is_relaid_after_the_atlas_rebuilds() {
        let ctx = egui::Context::default();
        install(&ctx);
        let input = || egui::RawInput {
            viewports: std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    native_pixels_per_point: Some(1.0),
                    ..Default::default()
                },
            ))
            .collect(),
            ..Default::default()
        };
        // Pass 1 lays the wordmark out against the default-curve atlas and
        // switches to the low-DPI curve; pass 2 starts on a rebuilt atlas.
        let mut galleys = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(input(), |ui| {
                sync_text_color_transfer(ui.ctx());
                galleys.push(wordmark_galley(ui));
            });
            output.textures_delta.clear();
        }
        assert!(!std::sync::Arc::ptr_eq(&galleys[0], &galleys[1]));
    }

    #[test]
    fn update_dot_clears_the_wordmark_ink_and_the_first_icon() {
        let ctx = egui::Context::default();
        install(&ctx);
        let mut target = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            target = wordmark_about_action(ui, 26.0, BG_CARD, true).response.rect;
        });
        output.textures_delta.clear();
        let mut ink = None;
        let mut dot = None;
        for clipped in &output.shapes {
            match &clipped.shape {
                egui::Shape::Text(text) => {
                    ink = Some(wordmark_ink_rect(&text.galley).translate(text.pos.to_vec2()));
                }
                egui::Shape::Circle(circle) if circle.fill == ACCENT => {
                    dot = Some(egui::Rect::from_center_size(
                        circle.center,
                        egui::Vec2::splat(2.0 * circle.radius),
                    ));
                }
                _ => {}
            }
        }
        let (ink, dot) = (ink.expect("wordmark text"), dot.expect("update dot"));
        assert!(
            dot.left() >= ink.right() + UPDATE_DOT_INK_GAP - 0.01,
            "dot {dot:?} must clear the letters {ink:?}"
        );
        assert!(
            !dot.intersects(ink),
            "dot {dot:?} overlaps the letters {ink:?}"
        );
        assert!((dot.center().y - ink.top()).abs() < 0.01);
        // The first icon target starts one wordmark gap after the target; the
        // compact gap is the tighter one.
        let first_icon_left = target.right() + wordmark_gap(true);
        assert!(
            dot.right() + 6.0 <= first_icon_left,
            "dot {dot:?} must stay well clear of the first icon at {first_icon_left}"
        );
    }

    #[test]
    fn text_styles_keep_the_minimum_sizes() {
        let styles = text_styles();
        assert_eq!(styles[&TextStyle::Small].size, 10.0);
        assert_eq!(styles[&TextStyle::Body].size, 12.5);
        assert_eq!(styles[&TextStyle::Monospace].size, 13.0);
        assert!(styles.values().all(|font| font.size >= 10.0));
    }

    #[test]
    fn layout_switches_to_compact_below_nine_hundred() {
        let wide = Layout::for_window(1280.0, 800.0);
        assert!(!wide.compact);
        assert_eq!(wide.gutter, 4.0);
        assert_eq!(wide.right_card_width, 360.0);
        assert_eq!(wide.explorer_default_width(), 360.0);
        assert!(wide.explorer_max_width(wide.content_width()) > 360.0);
        let mid = Layout::for_window(1000.0, 800.0);
        assert!(
            (mid.right_card_width - mid.content_width() * 0.35).abs() < 0.01,
            "900–1099 explorer default must stay at 35% of content width"
        );
        let compact_edge = Layout::for_window(899.0, 800.0);
        assert_eq!(compact_edge.right_card_width, 288.0);
        let mid_edge = Layout::for_window(1099.0, 800.0);
        assert_eq!(mid_edge.right_card_width, 360.0);
        assert_eq!(wide.top_height, 26.0);
        assert_eq!(wide.tab_height, 26.0);
        assert_eq!(wide.header_top(), 6.0);
        assert_eq!(wide.content_top(), 38.0);

        let compact = Layout::for_window(720.0, 480.0);
        assert!(compact.compact);
        assert_eq!(compact.gutter, 4.0);
        assert_eq!(compact.top_height, 24.0);
        assert_eq!(compact.tab_height, 24.0);
        assert_eq!(compact.header_top(), 5.0);
        assert_eq!(compact.content_top(), 34.0);
        assert_eq!(compact.right_card_width, 288.0);
        assert_eq!(
            compact.explorer_width(440.0, compact.content_width()),
            288.0
        );
        assert_eq!(
            compact.explorer_width(400.0, compact.content_width()),
            288.0
        );
        assert_eq!(
            compact.explorer_width(360.0, compact.content_width()),
            288.0
        );
        assert!(compact.explorer_max_width(compact.content_width()) > compact.right_card_width);
        assert!(compact.hide_preview_meta);
    }

    #[test]
    fn explorer_width_keeps_a_usable_left_surface() {
        let compact = Layout::for_window(720.0, 480.0);
        let max = compact.explorer_max_width(compact.content_width());
        assert!(max >= EXPLORER_MIN_WIDTH);
        assert!(
            compact.content_width() - compact.pane_gap - max >= compact.min_left_width(),
            "left surface lost its usable width"
        );
        assert_eq!(
            compact.explorer_width(1_000.0, compact.content_width()),
            max
        );
        assert_eq!(
            compact.explorer_width(10.0, compact.content_width()),
            EXPLORER_MIN_WIDTH
        );

        let wide = Layout::for_window(1280.0, 800.0);
        assert_eq!(wide.explorer_default_width(), 360.0);
        assert_eq!(
            wide.explorer_width(440.0, wide.content_width()),
            360.0,
            "the pre-Phase-12 440 default must migrate to the new 360 default"
        );
        assert_eq!(
            wide.explorer_width(400.0, wide.content_width()),
            360.0,
            "the interim Phase 12 400 default must migrate to the new 360 default"
        );
        assert_eq!(wide.explorer_width(360.0, wide.content_width()), 360.0);
        assert_eq!(wide.explorer_width(300.0, wide.content_width()), 300.0);
        assert_eq!(wide.explorer_width(320.0, wide.content_width()), 320.0);
        assert_eq!(wide.explorer_width(380.0, wide.content_width()), 380.0);
        assert_eq!(wide.explorer_width(420.0, wide.content_width()), 420.0);
        assert_eq!(
            compact.explorer_width(420.0, compact.content_width()),
            compact.explorer_max_width(compact.content_width())
        );
        let max = wide.explorer_max_width(wide.content_width());
        assert!(
            wide.content_width() - wide.pane_gap - max >= wide.min_left_width(),
            "left surface lost its usable width"
        );
    }

    #[test]
    fn clear_color_respects_the_kill_switch_and_native_backdrop() {
        let fallback = BG_CLEAR.to_srgba_unmultiplied();
        let native_token = BG_CLEAR_NATIVE.to_srgba_unmultiplied();
        assert!(
            fallback[0].abs_diff(10) <= 1
                && fallback[1].abs_diff(11) <= 1
                && fallback[2].abs_diff(14) <= 1
        );
        assert_eq!(fallback[3], 215);
        assert!(
            native_token[0].abs_diff(10) <= 1
                && native_token[1].abs_diff(11) <= 1
                && native_token[2].abs_diff(14) <= 1
        );
        assert_eq!(native_token[3], 135);
        assert!(
            fallback[3] > native_token[3],
            "the no-native fallback must be darker than the native clear"
        );
        assert_eq!(BG_CLEAR_SOLID, Color32::from_rgb(10, 11, 14));

        let in_app = clear_color();
        assert_eq!(in_app, clear_color_with_native(false));

        let expected_in_app_alpha = if TRANSLUCENT_WINDOW {
            215.0 / 255.0
        } else {
            1.0
        };
        assert!((in_app[3] - expected_in_app_alpha).abs() < 0.001);

        let native = clear_color_with_native(true);
        let expected_native_alpha = if TRANSLUCENT_WINDOW {
            135.0 / 255.0
        } else {
            1.0
        };
        assert!((native[3] - expected_native_alpha).abs() < 0.001);
        assert!(
            native[3] <= in_app[3],
            "a native backdrop must not make the clear color more opaque"
        );
    }

    #[test]
    fn card_frames_are_opaque_bordered_and_shadow_free() {
        let layout = Layout::for_window(1280.0, 800.0);
        let card = card_frame(&layout);
        assert_eq!(card.fill, BG_CARD);
        assert_eq!(card.stroke.color, BORDER);
        assert_eq!(card.shadow, Shadow::NONE);
        assert_eq!(card.corner_radius, CornerRadius::same(10));

        let floating = floating_frame();
        assert_eq!(floating.fill, BG_CARD);
        assert_eq!(floating.shadow, SHADOW_FLOAT);
    }

    #[test]
    fn card_and_primary_button_render_headless_shapes() {
        let ctx = egui::Context::default();
        install(&ctx);
        let layout = Layout::for_window(1280.0, 800.0);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 620.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            card_frame(&layout).show(ui, |ui| {
                ui.label("card body");
                primary_button(ui, "Use this folder", 28.0, true);
            });
        });
        let accent = output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) => rect.fill == ACCENT,
            _ => false,
        });
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
        assert!(accent, "primary button must be accent-filled");
    }

    #[test]
    fn middle_truncation_keeps_both_ends() {
        assert_eq!(truncate_middle("README.md", 20), "README.md");
        let truncated = truncate_middle("a-long-preview-filename.rs", 12);
        assert!(truncated.contains('…'));
        assert!(truncated.starts_with("a-lon"));
        assert!(truncated.ends_with(".rs"));
    }

    #[test]
    fn terminal_and_code_colors_meet_aa_contrast() {
        let palette = terminal_palette();
        for index in (1..=6).chain(8..=14) {
            let ratio = contrast_ratio(srgb(palette.ansi[index]), srgb(palette.background));
            assert!(ratio >= 4.5, "ANSI {index}: {ratio:.2}");
        }
        let source = "// a\nfn b() { let c = 1; d!(\"e\\n\"); }\nstruct F;\n";
        let result = made_explorer::highlight::Highlighter::new()
            .with_time_limit(std::time::Duration::MAX)
            .highlight(std::path::Path::new("a.rs"), source);
        for span in result.lines.iter().flat_map(|line| &line.spans) {
            let color = span.style.foreground;
            let ratio = contrast_ratio(srgb([color.r, color.g, color.b]), srgb_of(BG_CARD));
            assert!(ratio >= 4.5, "{:?}: {ratio:.2}", span.text);
        }
    }

    #[test]
    fn terminal_palette_uses_the_contract_background_and_bright_black() {
        let palette = terminal_palette();
        assert_eq!(palette.background, [11, 13, 16]);
        assert_eq!(palette.foreground, [215, 221, 231]);
        assert_eq!(palette.cursor, [215, 221, 231]);
        assert_eq!(palette.ansi[8], [112, 123, 142]);
        assert_eq!(palette.selection_background, [46, 58, 78]);
    }
}
