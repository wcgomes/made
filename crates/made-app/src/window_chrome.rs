//! The integrated title bar: geometry and the window-level band.
//!
//! The header band of the workspace layout (38px wide, 34px compact) is the
//! window's title bar on every screen. [`ChromeLayout`] is the one per-frame
//! source of truth for it: the macOS traffic-light clearance, the Windows and
//! Linux caption buttons, the resize ring, the window-drag handles and the
//! Linux outline. It is pure geometry over `(PlatformFamily, Layout,
//! ViewportFacts)`, so every family is unit-tested on any host. The egui layer
//! below it ([`paint_outline`], [`after_strip`], [`resize_ring`]) registers
//! those rectangles and turns presses into viewport commands.
//!
//! The frame calls them in three steps. [`paint_outline`] paints the Linux
//! outline first. [`after_strip`] runs after the tab strip, which knows which
//! parts of the band it left free: it registers a drag handle over each and
//! draws the caption buttons last, so they come after the Explorer toggle in
//! Tab order and paint over the outline. [`resize_ring`] runs at the very end,
//! so the ring beats any card that reaches into its 6px.
//!
//! Hit testing never depends on registration order here. egui pairs a
//! click-only widget with a drag widget registered beneath it
//! (`hit_test.rs`, `hit_test_on_close`), so a caption button sitting on a
//! resize ring would start a resize from a button press. The ring, the caption
//! buttons' interactive rectangles and the drag handles are therefore disjoint
//! by construction.

use eframe::egui::viewport::ResizeDirection;
use eframe::egui::{
    self, pos2, vec2, CornerRadius, CursorIcon, Id, PointerButton, Rect, Sense, Stroke, StrokeKind,
    Ui, ViewportCommand,
};
use made_platform::PlatformFamily;

use crate::theme::{self, Layout};

/// Width of a resize edge, inside the window.
pub const RING_EDGE: f32 = 6.0;
/// Side of a square resize corner.
pub const RING_CORNER: f32 = 10.0;
/// Over the caption buttons the ring is only this wide on the top and right
/// edges; the buttons own everything inside it.
pub const RING_BUTTON_BAND: f32 = 4.0;

/// Width of a caption button in the wide layout.
pub const CAPTION_BUTTON_WIDTH: f32 = 46.0;
/// Width of a caption button in the compact layout.
pub const CAPTION_BUTTON_WIDTH_COMPACT: f32 = 40.0;
/// Gap between the header icon group and Minimize in the wide layout.
pub const ICON_GROUP_GAP: f32 = 12.0;
/// Gap between the header icon group and Minimize in the compact layout.
pub const ICON_GROUP_GAP_COMPACT: f32 = 8.0;

/// Distance from the window's left edge to the close traffic light.
pub const TRAFFIC_LIGHT_LEFT_MARGIN: f32 = 12.0;
/// Clearance between the zoom traffic light and the first tab.
pub const TRAFFIC_LIGHT_CLEARANCE: f32 = 8.0;
/// Distance from the close light's left edge to the zoom light's right edge
/// when the metrics cannot be read: three 14pt buttons and two 6pt gaps.
pub const TRAFFIC_LIGHT_FALLBACK_SPAN: f32 = 54.0;

/// Window state the layout depends on, read from the viewport every frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewportFacts {
    pub maximized: bool,
    pub fullscreen: bool,
}

impl ViewportFacts {
    /// The current viewport's maximized and fullscreen state. Maximized is
    /// only refreshed off macOS (egui-winit avoids asking AppKit at runtime),
    /// where the band zooms through [`WindowRequest::Zoom`] instead.
    pub fn read(ctx: &egui::Context) -> Self {
        ctx.input(|input| {
            let viewport = input.viewport();
            Self {
                maximized: viewport.maximized.unwrap_or(false),
                fullscreen: viewport.fullscreen.unwrap_or(false),
            }
        })
    }
}

/// A window request the egui layer cannot send itself because it needs the
/// native window; `NativeApp` drains them after the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowRequest {
    /// Zoom the window (macOS title-bar double-click).
    Zoom,
}

/// What a caption button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionAction {
    Minimize,
    /// Maximize, or Restore while the window is maximized.
    Maximize,
    Close,
}

/// One Windows or Linux caption button: painted flush to the corner, but only
/// interactive outside the ring band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptionButton {
    pub action: CaptionAction,
    /// The full band-high rectangle that is painted.
    pub paint: Rect,
    /// The part that takes the pointer.
    pub interact: Rect,
}

/// One rectangle of the resize ring and the resize it starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RingZone {
    pub rect: Rect,
    pub direction: ResizeDirection,
}

/// The measured macOS strip inset: where the first tab starts, from the window
/// edge. `native_x` is `WindowChromeMetrics::traffic_lights_size.x`, which
/// after positioning the lights with left margin `L` is `L + span + L` in
/// native points; `zoom_factor` converts it to egui points. With no metrics
/// the span falls back to [`TRAFFIC_LIGHT_FALLBACK_SPAN`].
pub fn traffic_light_inset(native_x: Option<f32>, zoom_factor: f32) -> f32 {
    let left = TRAFFIC_LIGHT_LEFT_MARGIN;
    let span = native_x
        .map(|x| x / zoom_factor.max(f32::EPSILON) - 2.0 * left)
        .filter(|span| span.is_finite() && *span > 0.0)
        .unwrap_or(TRAFFIC_LIGHT_FALLBACK_SPAN);
    left + span + TRAFFIC_LIGHT_CLEARANCE
}

/// The title-bar geometry of one frame.
#[derive(Debug, Clone, PartialEq)]
pub struct ChromeLayout {
    family: PlatformFamily,
    window: Rect,
    compact: bool,
    gutter: f32,
    band_height: f32,
    facts: ViewportFacts,
    traffic_light_inset: f32,
    buttons: Vec<CaptionButton>,
    ring: Vec<RingZone>,
}

impl ChromeLayout {
    /// `traffic_light_inset` is the measured macOS inset
    /// ([`traffic_light_inset`]); `None` uses the fallback span.
    pub fn new(
        family: PlatformFamily,
        window: Rect,
        layout: &Layout,
        facts: ViewportFacts,
        traffic_light_inset: Option<f32>,
    ) -> Self {
        let mut chrome = Self {
            family,
            window,
            compact: layout.compact,
            gutter: layout.gutter,
            band_height: layout.content_top(),
            facts,
            traffic_light_inset: traffic_light_inset
                .unwrap_or_else(|| self::traffic_light_inset(None, 1.0)),
            buttons: Vec::new(),
            ring: Vec::new(),
        };
        chrome.buttons = chrome.compute_caption_buttons();
        chrome.ring = chrome.compute_ring_zones();
        chrome
    }

    pub fn family(&self) -> PlatformFamily {
        self.family
    }

    pub fn window(&self) -> Rect {
        self.window
    }

    pub fn facts(&self) -> ViewportFacts {
        self.facts
    }

    /// The title-bar band: the full window width, the header band high.
    pub fn band(&self) -> Rect {
        Rect::from_min_size(self.window.min, vec2(self.window.width(), self.band_height))
    }

    /// Where the tab strip starts. macOS windowed clears the traffic lights;
    /// everywhere else, and in native fullscreen where the system shows the
    /// lights in its own overlay, it is the window gutter.
    pub fn strip_left(&self) -> f32 {
        if self.family == PlatformFamily::MacOs && !self.facts.fullscreen {
            self.window.left() + self.traffic_light_inset
        } else {
            self.window.left() + self.gutter
        }
    }

    /// Whether the app draws its own caption buttons.
    pub fn has_caption_buttons(&self) -> bool {
        self.family != PlatformFamily::MacOs && !self.facts.fullscreen
    }

    fn caption_width(&self) -> f32 {
        if self.compact {
            CAPTION_BUTTON_WIDTH_COMPACT
        } else {
            CAPTION_BUTTON_WIDTH
        }
    }

    /// Minimize, Maximize and Close, adjacent and flush to the window's top
    /// and right edges. Empty on macOS and in fullscreen.
    pub fn caption_buttons(&self) -> &[CaptionButton] {
        &self.buttons
    }

    /// The invisible resize ring; see [`Self::compute_ring_zones`].
    pub fn ring_zones(&self) -> &[RingZone] {
        &self.ring
    }

    fn compute_caption_buttons(&self) -> Vec<CaptionButton> {
        if !self.has_caption_buttons() {
            return Vec::new();
        }
        let width = self.caption_width();
        let band = self.band();
        // The ring owns the outer band of the top and right edges, except
        // while the window is maximized.
        let inset = if self.facts.maximized {
            0.0
        } else {
            RING_BUTTON_BAND
        };
        [
            CaptionAction::Minimize,
            CaptionAction::Maximize,
            CaptionAction::Close,
        ]
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
            let right = self.window.right() - width * (2 - index) as f32;
            let paint =
                Rect::from_min_max(pos2(right - width, band.top()), pos2(right, band.bottom()));
            let interact = Rect::from_min_max(
                pos2(paint.left(), paint.top() + inset),
                pos2(
                    paint.right().min(self.window.right() - inset),
                    paint.bottom(),
                ),
            );
            CaptionButton {
                action,
                paint,
                interact,
            }
        })
        .collect()
    }

    /// Where the header icon group ends: a gap before Minimize where the
    /// caption buttons are drawn, the card right edge everywhere else.
    pub fn icon_group_right(&self) -> f32 {
        match self.caption_buttons().first() {
            Some(minimize) => {
                let gap = if self.compact {
                    ICON_GROUP_GAP_COMPACT
                } else {
                    ICON_GROUP_GAP
                };
                minimize.paint.left() - gap
            }
            None => self.window.right() - self.gutter,
        }
    }

    /// The resize ring: 6px edges and 10×10 corners, none on macOS
    /// (native edges) and none while maximized or fullscreen. Over the caption
    /// buttons the top and right edges are only [`RING_BUTTON_BAND`] wide and
    /// the north-east corner is trimmed to match, so no ring rectangle overlaps
    /// a button's interactive rectangle.
    fn compute_ring_zones(&self) -> Vec<RingZone> {
        if self.family == PlatformFamily::MacOs || self.facts.maximized || self.facts.fullscreen {
            return Vec::new();
        }
        let (edge, corner, band) = (RING_EDGE, RING_CORNER, RING_BUTTON_BAND);
        let (left, top, right, bottom) = (
            self.window.left(),
            self.window.top(),
            self.window.right(),
            self.window.bottom(),
        );
        let buttons_left = self
            .caption_buttons()
            .first()
            .map_or(right - corner, |minimize| minimize.paint.left());
        let band_bottom = self.band().bottom();
        let zone = |min: (f32, f32), max: (f32, f32), direction| RingZone {
            rect: Rect::from_min_max(pos2(min.0, min.1), pos2(max.0, max.1)),
            direction,
        };
        vec![
            zone(
                (left, top),
                (left + corner, top + corner),
                ResizeDirection::NorthWest,
            ),
            zone(
                (left, bottom - corner),
                (left + corner, bottom),
                ResizeDirection::SouthWest,
            ),
            zone(
                (right - corner, bottom - corner),
                (right, bottom),
                ResizeDirection::SouthEast,
            ),
            // North-east corner: the 4px top band and the 4px right band.
            zone(
                (right - corner, top),
                (right, top + band),
                ResizeDirection::NorthEast,
            ),
            zone(
                (right - band, top + band),
                (right, top + corner),
                ResizeDirection::NorthEast,
            ),
            zone(
                (left + corner, top),
                (buttons_left, top + edge),
                ResizeDirection::North,
            ),
            zone(
                (buttons_left, top),
                (right - corner, top + band),
                ResizeDirection::North,
            ),
            zone(
                (left + corner, bottom - edge),
                (right - corner, bottom),
                ResizeDirection::South,
            ),
            zone(
                (left, top + corner),
                (left + edge, bottom - corner),
                ResizeDirection::West,
            ),
            zone(
                (right - band, top + corner),
                (right, band_bottom),
                ResizeDirection::East,
            ),
            zone(
                (right - edge, band_bottom),
                (right, bottom - corner),
                ResizeDirection::East,
            ),
        ]
    }

    /// The 1px `BORDER` outline of a floating Linux window: square, none while
    /// maximized or fullscreen, and never on the other families, where the
    /// system draws the frame.
    pub fn outline(&self) -> Option<Rect> {
        (self.family == PlatformFamily::Linux && !self.facts.maximized && !self.facts.fullscreen)
            .then_some(self.window)
    }

    /// The parts of the band that move the window: the band minus the
    /// `extents` the strip reports (tabs, groups, `+`, the overflow trigger,
    /// the wordmark, the icon group), the caption buttons and the resize ring.
    /// Pairwise disjoint, none in fullscreen, and the whole band when the
    /// strip reports nothing and no ring or button claims part of it.
    pub fn handle_rects(&self, extents: &[Rect]) -> Vec<Rect> {
        if self.facts.fullscreen {
            return Vec::new();
        }
        let holes = extents
            .iter()
            .copied()
            .chain(self.buttons.iter().map(|button| button.paint))
            .chain(self.ring.iter().map(|zone| zone.rect));
        let mut free = vec![self.band()];
        for hole in holes {
            free = free
                .into_iter()
                .flat_map(|rect| subtract(rect, hole))
                .collect();
        }
        free
    }
}

/// Whether two rectangles share area (touching edges do not count).
pub fn overlaps(a: Rect, b: Rect) -> bool {
    a.min.x < b.max.x && b.min.x < a.max.x && a.min.y < b.max.y && b.min.y < a.max.y
}

/// `rect` minus `hole`, as up to four disjoint rectangles.
fn subtract(rect: Rect, hole: Rect) -> Vec<Rect> {
    if !overlaps(rect, hole) {
        return vec![rect];
    }
    let mut parts = Vec::with_capacity(4);
    if hole.top() > rect.top() {
        parts.push(Rect::from_min_max(rect.min, pos2(rect.right(), hole.top())));
    }
    if hole.bottom() < rect.bottom() {
        parts.push(Rect::from_min_max(
            pos2(rect.left(), hole.bottom()),
            rect.max,
        ));
    }
    let (top, bottom) = (rect.top().max(hole.top()), rect.bottom().min(hole.bottom()));
    if hole.left() > rect.left() {
        parts.push(Rect::from_min_max(
            pos2(rect.left(), top),
            pos2(hole.left(), bottom),
        ));
    }
    if hole.right() < rect.right() {
        parts.push(Rect::from_min_max(
            pos2(hole.right(), top),
            pos2(rect.right(), bottom),
        ));
    }
    parts
}

// ── egui layer ──────────────────────────────────────────────────────────────

/// Stable id of a caption button.
pub fn caption_button_id(action: CaptionAction) -> Id {
    Id::unique(("made-caption-button", action as u8))
}

/// Stable id of the `index`-th window-drag handle of the frame.
pub fn band_handle_id(index: usize) -> Id {
    Id::unique(("made-band-handle", index))
}

/// Stable id of the `index`-th rectangle of the resize ring.
pub fn ring_zone_id(index: usize) -> Id {
    Id::unique(("made-resize-ring", index))
}

fn resize_cursor(direction: ResizeDirection) -> CursorIcon {
    match direction {
        ResizeDirection::North => CursorIcon::ResizeNorth,
        ResizeDirection::South => CursorIcon::ResizeSouth,
        ResizeDirection::East => CursorIcon::ResizeEast,
        ResizeDirection::West => CursorIcon::ResizeWest,
        ResizeDirection::NorthEast => CursorIcon::ResizeNorthEast,
        ResizeDirection::SouthEast => CursorIcon::ResizeSouthEast,
        ResizeDirection::NorthWest => CursorIcon::ResizeNorthWest,
        ResizeDirection::SouthWest => CursorIcon::ResizeSouthWest,
    }
}

/// Paint the Linux outline, before the strip, so the caption buttons and
/// everything else paint over it.
pub fn paint_outline(ui: &mut Ui, chrome: &ChromeLayout) {
    if let Some(outline) = chrome.outline() {
        ui.painter().rect_stroke(
            outline,
            CornerRadius::ZERO,
            Stroke::new(1.0, theme::BORDER),
            StrokeKind::Inside,
        );
    }
}

/// Register the invisible resize ring. A press starts the system resize at
/// once. Call it last in the frame: the ring wins the outer 6px over any card,
/// tab or terminal that reaches into them, and stays clear of the caption
/// buttons by geometry, not by order. It is not a Tab stop.
pub fn resize_ring(ui: &mut Ui, chrome: &ChromeLayout) {
    for (index, zone) in chrome.ring_zones().iter().enumerate() {
        let response = ui.interact(zone.rect, ring_zone_id(index), Sense::CLICK | Sense::DRAG);
        if response.hovered() || response.is_pointer_button_down_on() {
            ui.ctx().set_cursor_icon(resize_cursor(zone.direction));
        }
        if response.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_pressed())
        {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(zone.direction));
        }
    }
}

/// Register the drag handles over the free band and draw the caption buttons,
/// after the strip (or the card, on screens without one). `extents` are the
/// rectangles the strip covers; pass none where there is no strip.
///
/// Handles are `Sense::CLICK | Sense::DRAG`, never `click_and_drag()`: that
/// adds the focus flag and would make every gap a Tab stop. A primary drag
/// starts the system window move, a double-click toggles maximized, and
/// nothing happens in fullscreen (there are no handles then).
pub fn after_strip(ui: &mut Ui, chrome: &ChromeLayout, extents: &[Rect]) -> Option<WindowRequest> {
    let mut request = None;
    for (index, rect) in chrome.handle_rects(extents).into_iter().enumerate() {
        let response = ui.interact(rect, band_handle_id(index), Sense::CLICK | Sense::DRAG);
        if response.drag_started_by(PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if response.double_clicked() {
            request = toggle_maximized(ui.ctx(), chrome);
        }
    }
    for button in chrome.caption_buttons() {
        let (name, glyph) = match button.action {
            CaptionAction::Minimize => ("Minimize", theme::IconGlyph::Minimize),
            CaptionAction::Maximize if chrome.facts().maximized => {
                ("Restore", theme::IconGlyph::Restore)
            }
            CaptionAction::Maximize => ("Maximize", theme::IconGlyph::Maximize),
            CaptionAction::Close => ("Close window", theme::IconGlyph::Close),
        };
        let action = theme::caption_button(
            ui,
            theme::CaptionButtonSpec {
                id: caption_button_id(button.action),
                glyph,
                name,
                paint: button.paint,
                interact: button.interact,
                danger: button.action == CaptionAction::Close,
            },
        );
        if action.activated {
            match button.action {
                CaptionAction::Minimize => {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true))
                }
                CaptionAction::Maximize => request = toggle_maximized(ui.ctx(), chrome),
                CaptionAction::Close => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            }
        }
    }
    request
}

/// Maximize or restore: a viewport command where the maximized state is
/// known, a zoom request on macOS.
fn toggle_maximized(ctx: &egui::Context, chrome: &ChromeLayout) -> Option<WindowRequest> {
    if chrome.family() == PlatformFamily::MacOs {
        return Some(WindowRequest::Zoom);
    }
    ctx.send_viewport_cmd(ViewportCommand::Maximized(!chrome.facts().maximized));
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILIES: [PlatformFamily; 3] = [
        PlatformFamily::MacOs,
        PlatformFamily::Windows,
        PlatformFamily::Linux,
    ];
    const SIZES: [(f32, f32); 2] = [(1280.0, 800.0), (720.0, 480.0)];

    fn chrome_for(family: PlatformFamily, size: (f32, f32), facts: ViewportFacts) -> ChromeLayout {
        let layout = Layout::for_window(size.0, size.1);
        let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(size.0, size.1));
        ChromeLayout::new(family, window, &layout, facts, None)
    }

    fn floating() -> ViewportFacts {
        ViewportFacts::default()
    }

    fn maximized() -> ViewportFacts {
        ViewportFacts {
            maximized: true,
            fullscreen: false,
        }
    }

    fn fullscreen() -> ViewportFacts {
        ViewportFacts {
            maximized: false,
            fullscreen: true,
        }
    }

    fn band_and_width(size: (f32, f32)) -> (f32, f32) {
        let layout = Layout::for_window(size.0, size.1);
        (
            layout.content_top(),
            if layout.compact {
                CAPTION_BUTTON_WIDTH_COMPACT
            } else {
                CAPTION_BUTTON_WIDTH
            },
        )
    }

    #[test]
    fn window_chrome_band_is_the_header_band() {
        for size in SIZES {
            let layout = Layout::for_window(size.0, size.1);
            let chrome = chrome_for(PlatformFamily::MacOs, size, floating());
            assert_eq!(
                chrome.band().height(),
                if layout.compact { 34.0 } else { 38.0 }
            );
            assert_eq!(chrome.band().width(), size.0);
        }
    }

    #[test]
    fn window_chrome_macos_clears_the_traffic_lights_and_drops_the_inset_in_fullscreen() {
        for size in SIZES {
            let windowed = chrome_for(PlatformFamily::MacOs, size, floating());
            // 12 + 54 + 8 with the fallback span: at least 8px past the zoom
            // light, which ends at 12 + 54.
            assert_eq!(windowed.strip_left(), 74.0);
            assert!(
                windowed.strip_left()
                    >= TRAFFIC_LIGHT_LEFT_MARGIN + TRAFFIC_LIGHT_FALLBACK_SPAN + 8.0
            );
            let full = chrome_for(PlatformFamily::MacOs, size, fullscreen());
            assert_eq!(full.strip_left(), 4.0, "fullscreen starts at the gutter");
            assert!(windowed.caption_buttons().is_empty());
            assert!(windowed.ring_zones().is_empty());
            assert!(windowed.outline().is_none());
            assert_eq!(windowed.icon_group_right(), size.0 - 4.0);
        }
    }

    #[test]
    fn window_chrome_traffic_light_inset_is_measured_with_a_fallback() {
        // Lights positioned with left margin 12: size.x = 12 + span + 12.
        assert_eq!(traffic_light_inset(Some(12.0 + 54.0 + 12.0), 1.0), 74.0);
        assert_eq!(traffic_light_inset(Some(12.0 + 60.0 + 12.0), 1.0), 80.0);
        // Native points divide by the zoom factor.
        assert_eq!(traffic_light_inset(Some(2.0 * 78.0), 2.0), 74.0);
        assert_eq!(traffic_light_inset(None, 1.0), 74.0);
        assert_eq!(
            traffic_light_inset(Some(0.0), 1.0),
            74.0,
            "not a real measure"
        );
        let measured = ChromeLayout::new(
            PlatformFamily::MacOs,
            Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0)),
            &Layout::for_window(1280.0, 800.0),
            floating(),
            Some(80.0),
        );
        assert_eq!(measured.strip_left(), 80.0);
    }

    #[test]
    fn window_chrome_caption_buttons_are_adjacent_flush_and_band_high() {
        for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
            for size in SIZES {
                let (band, width) = band_and_width(size);
                for facts in [floating(), maximized()] {
                    let chrome = chrome_for(family, size, facts);
                    let buttons = chrome.caption_buttons();
                    let actions: Vec<_> = buttons.iter().map(|button| button.action).collect();
                    assert_eq!(
                        actions,
                        [
                            CaptionAction::Minimize,
                            CaptionAction::Maximize,
                            CaptionAction::Close
                        ]
                    );
                    for button in buttons {
                        assert_eq!(button.paint.height(), band);
                        assert_eq!(button.paint.width(), width);
                        assert_eq!(button.paint.top(), 0.0, "flush to the top edge");
                    }
                    for pair in buttons.windows(2) {
                        assert_eq!(pair[0].paint.right(), pair[1].paint.left(), "no gaps");
                    }
                    assert_eq!(
                        buttons[2].paint.right(),
                        size.0,
                        "Close ends at the window edge"
                    );
                    let gap = if size.0 < 900.0 { 8.0 } else { 12.0 };
                    assert_eq!(chrome.icon_group_right(), buttons[0].paint.left() - gap);
                }
            }
        }
    }

    #[test]
    fn window_chrome_caption_buttons_are_hidden_in_fullscreen() {
        for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
            for size in SIZES {
                let chrome = chrome_for(family, size, fullscreen());
                assert!(chrome.caption_buttons().is_empty());
                assert!(chrome.ring_zones().is_empty());
                assert!(chrome.outline().is_none());
                assert!(chrome.handle_rects(&[]).is_empty(), "the band is inert");
                assert_eq!(
                    chrome.icon_group_right(),
                    size.0 - 4.0,
                    "ends at the card edge"
                );
                assert_eq!(chrome.strip_left(), 4.0);
            }
        }
        assert!(
            chrome_for(PlatformFamily::MacOs, (1280.0, 800.0), fullscreen())
                .handle_rects(&[])
                .is_empty()
        );
    }

    #[test]
    fn window_chrome_button_interactive_rects_leave_the_ring_band_unless_maximized() {
        for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
            for size in SIZES {
                let floating = chrome_for(family, size, floating());
                for button in floating.caption_buttons() {
                    assert_eq!(button.interact.top(), button.paint.top() + 4.0);
                    assert!(button.interact.right() <= size.0 - 4.0);
                    assert_eq!(button.interact.bottom(), button.paint.bottom());
                }
                let close = floating.caption_buttons()[2];
                assert_eq!(close.interact.right(), size.0 - 4.0);
                // Maximized: no ring, the buttons reach the corner.
                let maximized = chrome_for(family, size, maximized());
                for button in maximized.caption_buttons() {
                    assert_eq!(button.interact, button.paint);
                }
                assert!(maximized.ring_zones().is_empty());
            }
        }
    }

    #[test]
    fn window_chrome_ring_and_button_rectangles_are_disjoint() {
        for family in [PlatformFamily::Windows, PlatformFamily::Linux] {
            for size in SIZES {
                let chrome = chrome_for(family, size, floating());
                let zones = chrome.ring_zones();
                assert!(!zones.is_empty());
                for button in chrome.caption_buttons() {
                    for zone in zones {
                        assert!(
                            !overlaps(zone.rect, button.interact),
                            "{:?} overlaps {:?}",
                            zone,
                            button
                        );
                    }
                }
                for (index, a) in zones.iter().enumerate() {
                    for b in &zones[index + 1..] {
                        assert!(!overlaps(a.rect, b.rect), "{a:?} overlaps {b:?}");
                    }
                }
            }
        }
    }

    fn direction_at(chrome: &ChromeLayout, point: egui::Pos2) -> Option<ResizeDirection> {
        chrome
            .ring_zones()
            .iter()
            .find(|zone| zone.rect.contains(point))
            .map(|zone| zone.direction)
    }

    #[test]
    fn window_chrome_ring_has_six_pixel_edges_and_ten_pixel_corners() {
        let size = (1280.0, 800.0);
        let chrome = chrome_for(PlatformFamily::Windows, size, floating());
        let at = |x, y| direction_at(&chrome, pos2(x, y));
        assert_eq!(at(3.0, 400.0), Some(ResizeDirection::West));
        assert_eq!(at(7.0, 400.0), None);
        assert_eq!(at(640.0, 799.0 - 4.0), Some(ResizeDirection::South));
        assert_eq!(at(640.0, 799.0 - 7.0), None);
        assert_eq!(at(640.0, 3.0), Some(ResizeDirection::North));
        assert_eq!(at(640.0, 5.0), Some(ResizeDirection::North));
        assert_eq!(at(640.0, 7.0), None, "the free band moves the window there");
        assert_eq!(at(1279.0 - 3.0, 400.0), Some(ResizeDirection::East));
        assert_eq!(at(1.0, 1.0), Some(ResizeDirection::NorthWest));
        assert_eq!(at(9.0, 9.0), Some(ResizeDirection::NorthWest));
        assert_eq!(at(1.0, 799.0), Some(ResizeDirection::SouthWest));
        assert_eq!(at(1279.0, 799.0), Some(ResizeDirection::SouthEast));
        assert_eq!(at(1272.0, 792.0), Some(ResizeDirection::SouthEast));
    }

    #[test]
    fn window_chrome_ring_wins_within_four_pixels_of_the_buttons_and_yields_elsewhere() {
        let size = (1280.0, 800.0);
        let chrome = chrome_for(PlatformFamily::Linux, size, floating());
        let [minimize, _, close] = chrome.caption_buttons().try_into().unwrap();
        let at = |x, y| direction_at(&chrome, pos2(x, y));
        // The corner pixel and the 4px bands over Close belong to the ring.
        assert_eq!(at(1278.0, 2.0), Some(ResizeDirection::NorthEast));
        assert_eq!(at(1250.0, 2.0), Some(ResizeDirection::North));
        assert_eq!(at(1275.0, 20.0), None, "the button owns inside the band");
        assert_eq!(at(1278.0, 20.0), Some(ResizeDirection::East));
        // 6px below the top edge the buttons win.
        assert_eq!(at(1250.0, 6.0), None);
        assert!(close.interact.contains(pos2(1250.0, 6.0)));
        assert_eq!(at(minimize.paint.center().x, 6.0), None);
        assert!(minimize
            .interact
            .contains(pos2(minimize.paint.center().x, 6.0)));
        // Maximized: the corner pixel acts on Close, no ring exists.
        let maximized = chrome_for(PlatformFamily::Linux, size, maximized());
        let corner = pos2(1279.0, 0.0);
        assert_eq!(direction_at(&maximized, corner), None);
        assert!(maximized.caption_buttons()[2].interact.contains(corner));
    }

    #[test]
    fn window_chrome_handles_cover_exactly_the_free_band() {
        let extents = [
            Rect::from_min_size(pos2(4.0, 6.0), vec2(300.0, 26.0)),
            Rect::from_min_size(pos2(310.0, 6.0), vec2(28.0, 26.0)),
            Rect::from_min_size(pos2(600.0, 6.0), vec2(60.0, 26.0)),
        ];
        for family in FAMILIES {
            for size in SIZES {
                let chrome = chrome_for(family, size, floating());
                let handles = chrome.handle_rects(&extents);
                let area =
                    |rects: &[Rect]| rects.iter().map(|r| r.width() * r.height()).sum::<f32>();
                let mut claimed: Vec<Rect> = extents.to_vec();
                claimed.extend(chrome.caption_buttons().iter().map(|b| b.paint));
                claimed.extend(chrome.ring_zones().iter().map(|z| z.rect));
                for (index, a) in handles.iter().enumerate() {
                    assert!(a.width() > 0.0 && a.height() > 0.0);
                    assert!(chrome.band().contains_rect(*a));
                    for hole in &claimed {
                        assert!(!overlaps(*a, *hole), "{family:?} {a:?} overlaps {hole:?}");
                    }
                    for b in &handles[index + 1..] {
                        assert!(!overlaps(*a, *b), "{a:?} overlaps {b:?}");
                    }
                }
                // Band area = handles + the union of the holes inside it.
                let mut covered = vec![chrome.band()];
                for hole in &claimed {
                    covered = covered
                        .into_iter()
                        .flat_map(|rect| subtract(rect, *hole))
                        .collect();
                }
                assert!((area(&handles) - area(&covered)).abs() < 0.01);
                assert!(area(&handles) < chrome.band().width() * chrome.band().height());
            }
        }
    }

    #[test]
    fn window_chrome_handles_are_the_whole_band_when_nothing_is_reported() {
        let chrome = chrome_for(PlatformFamily::MacOs, (1280.0, 800.0), floating());
        assert_eq!(chrome.handle_rects(&[]), vec![chrome.band()]);
        // Windows and Linux leave the buttons and the ring out of it.
        let chrome = chrome_for(PlatformFamily::Windows, (1280.0, 800.0), floating());
        let handles = chrome.handle_rects(&[]);
        let left = chrome.caption_buttons()[0].paint.left();
        assert!(handles
            .iter()
            .all(|rect| rect.right() <= left || rect.top() >= 0.0));
        assert!(handles
            .iter()
            .all(|rect| rect.top() >= 6.0 || rect.left() >= 10.0));
        assert!(handles.iter().any(|rect| rect.contains(pos2(100.0, 20.0))));
        assert!(!handles.iter().any(|rect| rect.contains(pos2(100.0, 2.0))));
        assert!(!handles
            .iter()
            .any(|rect| rect.contains(pos2(left + 5.0, 20.0))));
        // Maximized: no ring, the handles reach the top edge.
        let maximized = chrome_for(PlatformFamily::Windows, (1280.0, 800.0), maximized());
        assert!(maximized
            .handle_rects(&[])
            .iter()
            .any(|rect| rect.contains(pos2(100.0, 0.5))));
    }

    #[test]
    fn window_chrome_linux_outline_is_one_floating_square_border() {
        for size in SIZES {
            let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(size.0, size.1));
            assert_eq!(
                chrome_for(PlatformFamily::Linux, size, floating()).outline(),
                Some(window)
            );
            assert_eq!(
                chrome_for(PlatformFamily::Linux, size, maximized()).outline(),
                None
            );
            assert_eq!(
                chrome_for(PlatformFamily::Linux, size, fullscreen()).outline(),
                None
            );
            assert_eq!(
                chrome_for(PlatformFamily::Windows, size, floating()).outline(),
                None
            );
            assert_eq!(
                chrome_for(PlatformFamily::MacOs, size, floating()).outline(),
                None
            );
        }
    }

    #[test]
    fn window_chrome_icon_group_end_matches_the_card_edge_without_buttons() {
        for size in SIZES {
            assert_eq!(
                chrome_for(PlatformFamily::MacOs, size, floating()).icon_group_right(),
                size.0 - 4.0
            );
        }
    }
}
