//! What every part of the chat is drawn with: its grounds, its letters, its
//! marks and its buttons.

use std::path::Path;
use std::time::Duration;

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Id, Key, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};
use made_explorer::tree::EntryKind;

use super::item::Cx;
use crate::theme::{self, paint_line_icon, LineIcon};

/// The message field and what the agent asks.
pub(super) const CARD: Color32 = Color32::from_rgb(0x1E, 0x22, 0x2A);
/// The part of a card that is about it, not its content.
pub(super) const FOOT: Color32 = Color32::from_rgb(0x1A, 0x1E, 0x25);
/// What lies in the conversation: a subagent, the steps, a page.
pub(super) const PANEL: Color32 = theme::BG_ELEVATED;
/// Code, commands and outputs.
pub(super) const CODE: Color32 = Color32::from_rgb(0x14, 0x17, 0x1C);
pub(super) const MENU: Color32 = Color32::from_rgb(0x20, 0x25, 0x2D);
/// The row of a menu that the keyboard is on.
pub(super) const MARKED: Color32 = Color32::from_rgb(0x2B, 0x32, 0x3D);
/// A control that can be pressed.
pub(super) const SOFT: Color32 = Color32::from_rgb(0x2A, 0x30, 0x3A);
const SOFT_LIT: Color32 = Color32::from_rgb(0x32, 0x3A, 0x46);
const SOFT_LINE: Color32 = Color32::from_rgb(0x34, 0x3B, 0x47);
pub(super) const LINE: Color32 = Color32::from_rgb(0x2C, 0x32, 0x3D);
pub(super) const MENU_LINE: Color32 = Color32::from_rgb(0x32, 0x39, 0x45);
/// Between the parts of a card.
pub(super) const DIVIDER: Color32 = Color32::from_rgb(0x28, 0x2E, 0x38);
/// What is left of a scale.
pub(super) const UNLIT: Color32 = Color32::from_rgb(0x3A, 0x41, 0x4D);

pub(super) const CARD_RADIUS: u8 = 16;

pub(super) fn font(size: f32) -> FontId {
    crate::render::document_font(size, false, false)
}

pub(super) fn bold(size: f32) -> FontId {
    crate::render::document_font(size, true, false)
}

pub(super) fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// `color` as a ground for a mark in it.
pub(super) fn tint(color: Color32) -> Color32 {
    color.gamma_multiply(0.14)
}

/// A line of text at `left`, no wider than `room`. Returns where it ends.
pub(super) fn text(
    ui: &Ui,
    left: Pos2,
    words: &str,
    font: FontId,
    color: Color32,
    room: f32,
) -> f32 {
    if words.is_empty() || room < 4.0 {
        return left.x;
    }
    let galley =
        theme::paint_ellipsized_centered(ui.painter(), left.x, left.y, words, font, color, room);
    left.x + galley.size().x
}

/// The same, ending at `right`. Returns where it begins.
pub(super) fn text_before(ui: &Ui, right: Pos2, words: &str, font: FontId, color: Color32) -> f32 {
    let galley = ui.painter().layout_no_wrap(words.to_owned(), font, color);
    let size = galley.size();
    let at = egui::pos2(right.x - size.x, right.y - size.y / 2.0);
    ui.painter().galley(at, galley, color);
    at.x
}

/// The ground of a card above the conversation, with its shadow and the light
/// on its upper edge.
pub(super) fn card(rect: Rect, line: Color32) -> Shape {
    let radius = CornerRadius::same(CARD_RADIUS);
    let edge = egui::pos2(rect.left() + f32::from(CARD_RADIUS), rect.top() + 1.5);
    let light = Stroke::new(1.0, Color32::from_white_alpha(9));
    let end = egui::pos2(rect.right() - f32::from(CARD_RADIUS), edge.y);
    Shape::Vec(vec![
        theme::SHADOW_CARD.as_shape(rect, radius).into(),
        egui::epaint::RectShape::new(
            rect,
            radius,
            CARD,
            Stroke::new(1.0, line),
            StrokeKind::Inside,
        )
        .into(),
        Shape::line_segment([edge, end], light),
    ])
}

/// The lower part of a card from `top` on, or its upper part down to there.
pub(super) fn card_part(rect: Rect, at: f32, lower: bool) -> Shape {
    let inner = rect.shrink(1.0);
    let round = CARD_RADIUS - 1;
    let (part, radius) = if lower {
        let radius = CornerRadius {
            sw: round,
            se: round,
            ..CornerRadius::ZERO
        };
        (inner.with_min_y(at), radius)
    } else {
        let radius = CornerRadius {
            nw: round,
            ne: round,
            ..CornerRadius::ZERO
        };
        (inner.with_max_y(at), radius)
    };
    let line = Stroke::new(1.0, DIVIDER);
    let ends = [egui::pos2(inner.left(), at), egui::pos2(inner.right(), at)];
    Shape::Vec(vec![
        Shape::rect_filled(part, radius, FOOT),
        Shape::line_segment(ends, line),
    ])
}

/// The ground of a menu or a list over the chat.
pub(super) fn paint_menu(painter: &egui::Painter, rect: Rect) {
    let radius = CornerRadius::same(14);
    painter.add(theme::SHADOW_MENU.as_shape(rect, radius));
    let line = Stroke::new(1.0, MENU_LINE);
    painter.rect(rect, radius, MENU, line, StrokeKind::Inside);
}

/// The same as a frame around what is in it.
pub(super) fn menu_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(MENU)
        .stroke(Stroke::new(1.0, MENU_LINE))
        .corner_radius(CornerRadius::same(14))
        .shadow(theme::SHADOW_MENU)
}

/// A mark on a ground of its own color.
pub(super) fn tile(ui: &Ui, rect: Rect, icon: LineIcon, color: Color32) {
    let radius = CornerRadius::from(rect.height() * 0.29);
    ui.painter().rect_filled(rect, radius, tint(color));
    let side = (rect.height() * 0.57).round();
    paint_line_icon(ui.painter(), rect.center(), side, icon, color);
}

/// The mark of the agent, as its tabs have it.
pub(super) fn agent_mark(ui: &Ui, center: Pos2, side: f32, cx: &Cx<'_>) {
    match cx.mark {
        Some(mark) => {
            let slot = Rect::from_center_size(center, Vec2::splat(side));
            crate::tooltip::paint_mark(ui, slot, mark);
        }
        None => {
            let color = theme::TEXT_SECONDARY;
            paint_line_icon(ui.painter(), center, side, LineIcon::Prompt, color);
        }
    }
}

/// The icon that the explorer shows for a file or a folder of this name.
pub(super) fn file_icon(ui: &Ui, center: Pos2, side: f32, path: &str) {
    let folder = path.ends_with(['/', '\\']);
    let path = path.trim_end_matches(['/', '\\']);
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let kind = if folder {
        EntryKind::Directory
    } else {
        EntryKind::File
    };
    if let Some(icon) = crate::explorer_icons::resolve(name, kind, false) {
        crate::explorer_view::paint_entry_icon_sized(ui, center, side, icon);
    }
}

/// The name of a folder, with the sign that it is one.
pub(super) fn folder_name(folder: &Path) -> String {
    let name = folder.file_name().unwrap_or(folder.as_os_str());
    super::escape::one_line(&name.to_string_lossy(), 80)
}

/// A color that stays the same for a name.
pub(super) fn color_of(name: &str) -> Color32 {
    const COLORS: [Color32; 5] = [
        theme::VIOLET,
        theme::SUCCESS,
        theme::PINK,
        theme::INFO,
        Color32::from_rgb(0xD9, 0x93, 0x6F),
    ];
    // FNV-1a: the same in every run.
    let hash = name.bytes().fold(0x811C_9DC5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    COLORS[hash as usize % COLORS.len()]
}

/// Parts of a whole in `rect`: done, at work, and left.
pub(super) fn progress(
    ui: &Ui,
    rect: Rect,
    done: usize,
    running: bool,
    all: usize,
    accent: Color32,
) {
    let left = Color32::from_rgb(0x2F, 0x36, 0x42);
    let radius = CornerRadius::from(rect.height() / 2.0);
    let color = |index: usize| {
        if index < done {
            accent
        } else if running && index == done {
            accent.gamma_multiply(0.4)
        } else {
            left
        }
    };
    let part = (rect.width() + 3.0) / all.max(1) as f32 - 3.0;
    if part < 3.0 {
        // Too many to tell apart.
        ui.painter().rect_filled(rect, radius, left);
        let share = done as f32 / all.max(1) as f32;
        let lit = rect.with_max_x(rect.left() + rect.width() * share);
        ui.painter().rect_filled(lit, radius, accent);
        return;
    }
    for index in 0..all {
        let at = egui::pos2(rect.left() + index as f32 * (part + 3.0), rect.top());
        let place = Rect::from_min_size(at, egui::vec2(part, rect.height()));
        ui.painter().rect_filled(place, radius, color(index));
    }
}

/// How bright the mark of what is at work is now, from 0 to 1. It stands still
/// when motion is off.
fn beat(ui: &Ui) -> f32 {
    if super::motion(ui.ctx()) {
        f32::from(crate::ui::busy_dot_color(ui).a()) / 255.0
    } else {
        1.0
    }
}

/// The icon of what is at work.
pub(super) fn pulsing_icon(ui: &Ui, center: Pos2, icon: LineIcon, color: Color32) {
    // One that nobody sees asks for no frames.
    if ui.clip_rect().contains(center) {
        let color = color.gamma_multiply(0.35 + 0.65 * beat(ui));
        paint_line_icon(ui.painter(), center, 16.0, icon, color);
    }
}

/// What works in the background may do so for hours beside an idle chat: its
/// mark moves for a moment, and rests until this time is over.
const ROUND: f64 = 4.0;
/// The eyes of a subagent from when on. They light up, blink twice and go back
/// to the color of the rest.
const BLINK: [(f64, Option<LineIcon>); 10] = [
    (0.0, Some(LineIcon::EyesOpen)),
    (0.3, Some(LineIcon::EyesHalf)),
    (0.36, Some(LineIcon::EyesClosed)),
    (0.52, Some(LineIcon::EyesHalf)),
    (0.58, Some(LineIcon::EyesOpen)),
    (0.8, Some(LineIcon::EyesHalf)),
    (0.86, Some(LineIcon::EyesClosed)),
    (1.02, Some(LineIcon::EyesHalf)),
    (1.08, Some(LineIcon::EyesOpen)),
    (1.5, None),
];
/// The side of the mark of a subagent that works; its eyes need the room.
const AGENT_SIDE: f32 = 19.0;
/// The steps in which a command turns green and back, and how long each takes.
const GLOW: usize = 14;
const GLOW_STEP: f64 = 0.12;

/// The mark of a task that runs: a subagent blinks, a command turns from `color`
/// to green and back. Not all subagents blink at once; `which` tells them apart.
pub(super) fn working_icon(ui: &Ui, center: Pos2, icon: LineIcon, color: Color32, which: Id) {
    let blinks = icon == LineIcon::Agent;
    let side = if blinks { AGENT_SIDE } else { 16.0 };
    let paint = |icon, color| paint_line_icon(ui.painter(), center, side, icon, color);
    if !super::motion(ui.ctx()) || !ui.clip_rect().contains(center) {
        return paint(icon, color);
    }
    // Two places in time, so that many of them need few frames.
    let turn = if blinks { which.value() % 2 } else { 0 };
    let turn = turn as f64 * ROUND / 2.0;
    // A frame that comes just before its time is taken for it.
    let time = ui.input(|input| input.time) + 0.002;
    let gone = (time + turn).rem_euclid(ROUND);
    let next = if blinks {
        let step = BLINK.iter().rposition(|(from, _)| gone >= *from);
        let step = step.unwrap_or_default();
        match BLINK[step].1 {
            Some(eyes) => {
                paint(LineIcon::AgentHead, color);
                paint(eyes, Color32::WHITE);
            }
            None => paint(icon, color),
        }
        BLINK.get(step + 1).map_or(ROUND, |(from, _)| *from)
    } else {
        let step = ((gone / GLOW_STEP) as usize).min(GLOW);
        let share = (step as f32 / GLOW as f32 * std::f32::consts::PI).sin();
        paint(icon, color.lerp_to_gamma(theme::ACCENT, share.max(0.0)));
        if step < GLOW {
            (step + 1) as f64 * GLOW_STEP
        } else {
            ROUND
        }
    };
    let left = Duration::from_secs_f64(next - gone + 0.002);
    ui.ctx().request_repaint_after(left);
}

/// The dot of what is at work, where no icon tells what it does.
pub(super) fn pulse(ui: &Ui, center: Pos2, color: Color32) {
    if !ui.clip_rect().contains(center) {
        return;
    }
    let share = beat(ui);
    let halo = color.gamma_multiply(0.18 * share);
    ui.painter().circle_filled(center, 6.5, halo);
    ui.painter()
        .circle_filled(center, 3.5, color.gamma_multiply(0.45 + 0.55 * share));
}

/// A key to press, as it is written on it. Returns where it ends.
pub(super) fn key(ui: &Ui, left: Pos2, words: &str) -> f32 {
    let color = theme::TEXT_SECONDARY;
    let galley = ui
        .painter()
        .layout_no_wrap(words.to_owned(), font(11.0), color);
    let size = galley.size() + egui::vec2(12.0, 4.0);
    let place = Rect::from_min_size(egui::pos2(left.x, left.y - size.y / 2.0), size);
    ui.painter()
        .rect_filled(place, CornerRadius::same(5), MARKED);
    ui.painter()
        .galley(place.min + egui::vec2(6.0, 2.0), galley, color);
    place.right()
}

/// Keys with what they do, one after the other.
pub(super) fn keys(ui: &Ui, left: Pos2, hints: &[(&str, &str)], gap: f32) -> f32 {
    let mut at = left;
    for (index, (press, does)) in hints.iter().enumerate() {
        if index > 0 {
            at.x += gap;
        }
        at.x = key(ui, at, press) + 7.0;
        at.x = text(ui, at, does, font(12.0), theme::TEXT_TERTIARY, 400.0);
    }
    at.x
}

/// The room that `keys` needs.
pub(super) fn keys_width(ui: &Ui, hints: &[(&str, &str)], gap: f32) -> f32 {
    let color = theme::TEXT_TERTIARY;
    let width = |words: &str, size: f32| {
        let words = words.to_owned();
        let galley = ui.painter().layout_no_wrap(words, font(size), color);
        galley.size().x
    };
    let all = hints
        .iter()
        .map(|(press, does)| width(press, 11.0) + 19.0 + width(does, 12.0) + gap);
    all.sum::<f32>() - gap
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// The usual next step.
    Main,
    Soft,
    Ghost,
    Danger,
}

/// A button with words, and what belongs to them in code letters.
pub(super) struct Button<'a> {
    pub(super) label: &'a str,
    pub(super) code: &'a str,
    pub(super) icon: Option<LineIcon>,
    pub(super) kind: Kind,
    /// What a screen reader says.
    pub(super) name: &'a str,
    /// It is not to be pressed yet, and says so by being faint.
    pub(super) waits: bool,
}

impl<'a> Button<'a> {
    pub(super) const HEIGHT: f32 = 32.0;
    const PAD: f32 = 13.0;
    /// The code of a button is no longer than this; all of it stands below.
    const CODE: f32 = 220.0;

    pub(super) fn new(label: &'a str, kind: Kind) -> Self {
        Self {
            label,
            code: "",
            icon: None,
            kind,
            name: label,
            waits: false,
        }
    }

    pub(super) fn icon(self, icon: LineIcon) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    fn colors(&self) -> (Color32, Color32, Color32) {
        let none = Color32::TRANSPARENT;
        match self.kind {
            Kind::Main => (theme::ACCENT, theme::ACCENT, theme::ACCENT_TEXT),
            Kind::Soft => (SOFT, SOFT_LINE, theme::TEXT_PRIMARY),
            Kind::Ghost => (none, none, theme::TEXT_SECONDARY),
            Kind::Danger => (
                theme::ERROR.gamma_multiply(0.12),
                theme::ERROR.gamma_multiply(0.25),
                theme::ERROR,
            ),
        }
    }

    fn galleys(
        &self,
        ui: &Ui,
    ) -> (
        std::sync::Arc<egui::Galley>,
        Option<std::sync::Arc<egui::Galley>>,
    ) {
        let (_, _, color) = self.colors();
        let font = if self.kind == Kind::Main {
            bold(13.0)
        } else {
            font(13.0)
        };
        let painter = ui.painter();
        let label = painter.layout_no_wrap(self.label.to_owned(), font, color);
        let code = (!self.code.is_empty()).then(|| {
            let color = theme::TEXT_SECONDARY;
            let job = theme::ellipsized_job(self.code, mono(12.0), color, Self::CODE);
            painter.layout_job(job)
        });
        (label, code)
    }

    pub(super) fn width(&self, ui: &Ui) -> f32 {
        let (label, code) = self.galleys(ui);
        let icon = if self.icon.is_some() { 22.0 } else { 0.0 };
        let code = code.map_or(0.0, |code| code.size().x + 7.0);
        (icon + label.size().x + code + 2.0 * Self::PAD).ceil()
    }

    /// Draws it at `rect`, and returns what the pointer does with it.
    pub(super) fn paint(&self, ui: &Ui, rect: Rect, id: Id, enabled: bool) -> Response {
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect.intersect(ui.clip_rect()), id, sense);
        let (mut fill, mut line, color) = self.colors();
        if enabled && !self.waits && response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            match self.kind {
                Kind::Main => {
                    fill = theme::ACCENT_HOVER;
                    line = fill;
                }
                Kind::Soft => fill = SOFT_LIT,
                Kind::Ghost => fill = SOFT,
                Kind::Danger => fill = theme::ERROR.gamma_multiply(0.2),
            }
        }
        if enabled && response.is_pointer_button_down_on() {
            match self.kind {
                Kind::Main => fill = theme::ACCENT_PRESSED,
                _ => fill = fill.gamma_multiply(0.8),
            }
        }
        let enabled = enabled && !self.waits;
        let shown = if enabled { 1.0 } else { 0.55 };
        let painter = ui.painter();
        let radius = CornerRadius::same(9);
        painter.rect(
            rect,
            radius,
            fill.gamma_multiply(shown),
            Stroke::new(1.0, line.gamma_multiply(shown)),
            StrokeKind::Inside,
        );
        let (label, code) = self.galleys(ui);
        let mut at = egui::pos2(rect.left() + Self::PAD, rect.center().y);
        if let Some(icon) = self.icon {
            let place = at + egui::vec2(7.5, 0.0);
            let color = if self.kind == Kind::Soft {
                theme::TEXT_SECONDARY
            } else {
                color
            };
            paint_line_icon(painter, place, 15.0, icon, color.gamma_multiply(shown));
            at.x += 22.0;
        }
        let width = label.size().x;
        let place = egui::pos2(at.x, at.y - label.size().y / 2.0);
        painter.galley_with_override_text_color(place, label, color.gamma_multiply(shown));
        if let Some(code) = code {
            let place = egui::pos2(at.x + width + 7.0, at.y - code.size().y / 2.0);
            let color = theme::TEXT_SECONDARY.gamma_multiply(shown);
            painter.galley_with_override_text_color(place, code, color);
        }
        if response.has_focus() {
            theme::paint_focus_ring(ui, rect, radius, CARD);
        }
        let name = self.name;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        response
    }

    /// Draws it at `rect`. Returns whether it was activated.
    pub(super) fn press(&self, ui: &Ui, rect: Rect, id: Id, cx: &mut Cx<'_>) -> bool {
        let response = self.paint(ui, rect, id, true);
        cx.stop(id);
        if response.gained_focus() && !response.clicked() {
            cx.reveal = Some((rect.y_range(), false));
        }
        response.clicked() || pressed(ui, &response, cx)
    }

    /// Draws it into a row. Returns whether it was activated.
    pub(super) fn show(&self, ui: &mut Ui, id: Id, cx: &mut Cx<'_>) -> bool {
        let size = egui::vec2(self.width(ui), Self::HEIGHT);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        self.press(ui, rect, id, cx)
    }

    /// Draws it with its right end at `right`. Returns where it begins and
    /// whether it was activated.
    pub(super) fn before(&self, ui: &Ui, right: Pos2, id: Id, cx: &mut Cx<'_>) -> (f32, bool) {
        let size = egui::vec2(self.width(ui), Self::HEIGHT);
        let at = egui::pos2(right.x - size.x, right.y - size.y / 2.0);
        let rect = Rect::from_min_size(at, size);
        (at.x, self.press(ui, rect, id, cx))
    }
}

/// Something that the user should know, with what can be done about it.
pub(super) struct Notice<'a> {
    pub(super) icon: LineIcon,
    pub(super) tone: Color32,
    pub(super) title: &'a str,
    pub(super) text: &'a str,
}

impl Notice<'_> {
    const PAD: Vec2 = egui::vec2(13.0, 11.0);
    const TILE: f32 = 34.0;
    pub(super) const INDENT: f32 = Self::PAD.x + Self::TILE + 13.0;

    fn galleys(&self, ui: &Ui, room: f32) -> [std::sync::Arc<egui::Galley>; 2] {
        let lay = |words: &str, font, color| {
            ui.painter()
                .layout(words.to_owned(), font, color, room.max(40.0))
        };
        [
            lay(self.title, bold(14.0), theme::TEXT_PRIMARY),
            lay(self.text, font(13.0), theme::TEXT_SECONDARY),
        ]
    }

    /// How high it is in `width`, of which `right` is taken by its actions.
    pub(super) fn height(&self, ui: &Ui, width: f32, right: f32) -> f32 {
        let room = width - Self::INDENT - Self::PAD.x - right;
        let [title, text] = self.galleys(ui, room);
        let mut words = title.size().y;
        if !self.text.is_empty() {
            words += 3.0 + text.size().y;
        }
        words.max(Self::TILE) + 2.0 * Self::PAD.y
    }

    pub(super) fn paint_ground(ui: &Ui, rect: Rect, tone: Color32) {
        let ground = tone.gamma_multiply(0.07);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(12), ground);
    }

    pub(super) fn paint(&self, ui: &Ui, rect: Rect, right: f32) {
        let room = rect.width() - Self::INDENT - Self::PAD.x - right;
        let [title, text] = self.galleys(ui, room);
        let slot = Rect::from_center_size(
            egui::pos2(
                rect.left() + Self::PAD.x + Self::TILE / 2.0,
                rect.center().y,
            ),
            Vec2::splat(Self::TILE),
        );
        tile(ui, slot, self.icon, self.tone);
        let below = title.size().y + 3.0;
        let mut words = title.size().y;
        if !self.text.is_empty() {
            words = below + text.size().y;
        }
        let at = egui::pos2(rect.left() + Self::INDENT, rect.center().y - words / 2.0);
        ui.painter().galley(at, title, theme::TEXT_PRIMARY);
        ui.painter()
            .galley(at + egui::vec2(0.0, below), text, theme::TEXT_SECONDARY);
    }
}

/// Whether the keyboard activated what has it.
pub(super) fn pressed(ui: &Ui, response: &Response, cx: &Cx<'_>) -> bool {
    let key =
        |input: &egui::InputState| input.key_pressed(Key::Enter) || input.key_pressed(Key::Space);
    cx.active && response.has_focus() && ui.input(key)
}

/// A small icon that acts.
pub(super) fn icon_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: LineIcon,
    name: &str,
    cx: &mut Cx<'_>,
) -> bool {
    let (response, activated) = super::item::row_button(ui, rect, id, name, cx);
    let response = response.on_hover_text(name);
    let radius = CornerRadius::same(9);
    let lit = response.hovered() || response.has_focus();
    if lit {
        ui.painter().rect_filled(rect, radius, SOFT);
    }
    let color = if lit {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    let side = (rect.height() * 0.57).round();
    paint_line_icon(ui.painter(), rect.center(), side, icon, color);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    activated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_color_and_names_differ() {
        let names = ["builder", "explorer", "reviewer", "researcher", "planner"];
        let colors = names.map(color_of);
        assert_eq!(names.map(color_of), colors);
        let mut kinds: Vec<_> = colors.iter().map(|color| color.to_array()).collect();
        kinds.sort_unstable();
        kinds.dedup();
        assert!(kinds.len() >= 3, "{colors:?}");
    }
}
