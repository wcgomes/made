//! The panel of a tab's own browser: its icon over the terminal, its header
//! and the live page, which takes the user's pointer and keyboard.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, CornerRadius, Event, FontId, Key, Modifiers, PointerButton, Pos2, Rect, RichText,
    Sense, Ui, UiBuilder,
};
use made_platform::PlatformFamily;
use serde_json::{json, Value};

use super::{server::ServerQuestion, Repair, Setup};
use super::{BrowserLayout, PageDialog, PageState, PageTab};
use crate::explorer_view::paint_card_header;
use crate::sanitize::sanitize_display;
use crate::theme::{self, Layout};
use crate::workbench::artifacts::above_turn_bar;
use crate::workbench::Workbench;

/// Distance of the icon from the terminal card's edges.
pub(crate) const BUTTON_INSET: f32 = 6.0;
pub(crate) const BUTTON_SIDE: f32 = 24.0;
const MIN_SPLIT_PART: f32 = 240.0;
/// Least height of the notice between the header and the page.
const BAND_HEIGHT: f32 = 28.0;
/// Where a notice's text and its actions no longer share a line.
const BAND_STACKS_BELOW: f32 = 560.0;
const BAND_LINES: usize = 6;
const TAB_HEIGHT: f32 = 24.0;
const TAB_ICON: f32 = 14.0;
const TAB_GAP: f32 = 4.0;
const TAB_WIDTH: egui::Rangef = egui::Rangef {
    min: 96.0,
    max: 200.0,
};
/// Radius of the dot that says a browser runs.
pub(crate) const DOT_RADIUS: f32 = 2.5;
const IN_USE_LABEL: &str = "In use by the agent";
/// The narrowest toolbar that opens the page in the user's own browser.
const EXTERNAL_ROOM: f32 = 288.0;
/// The narrowest toolbar that offers the page's theme.
const SCHEME_ROOM: f32 = 260.0;
/// The narrowest toolbar that offers the browser's ordinary name.
const NAME_ROOM: f32 = 316.0;
/// The narrowest toolbar with these words.
const IN_USE_LABEL_ROOM: f32 = 438.0;
const ADDRESS_HEIGHT: f32 = 26.0;
const ADDRESS_SELECTION: egui::Color32 = egui::Color32::from_rgb(58, 84, 124);
const TERMS_URL: &str = "https://www.google.com/chrome/terms/";
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// UI state of one tab's browser panel.
pub(crate) struct BrowserView {
    texture: Option<egui::TextureHandle>,
    /// What the texture holds.
    pub(super) image: Option<Arc<egui::ColorImage>>,
    pub(crate) address: String,
    pub(super) address_focus_pending: bool,
    /// The address got the keyboard: a click without a drag selects all of it.
    address_entered: bool,
    /// The answer typed for a page's `prompt`.
    answer: Option<String>,
    pub(super) page_focus_pending: bool,
    /// The question about a download was brought to the user's attention.
    asked: bool,
    /// The active tab that was last scrolled into view.
    shown_tab: Option<String>,
    /// The sites' icons on the tabs, by address.
    icons: std::collections::HashMap<std::sync::Arc<str>, egui::TextureHandle>,
    /// What the user types for the page's own size.
    pub(super) custom: Option<super::size_view::Custom>,
    /// Share of the area the terminal keeps in the split.
    pub(crate) split: f32,
    /// The last command of an answer that ended.
    pub(super) answered: Option<Instant>,
    pointer: Option<Pos2>,
    held: Option<PointerButton>,
    last_press: Option<(Instant, Pos2, u32)>,
    /// What an input method composes, not yet in the page.
    composing: String,
}

impl Default for BrowserView {
    fn default() -> Self {
        Self {
            texture: None,
            image: None,
            address: String::new(),
            address_focus_pending: false,
            address_entered: false,
            answer: None,
            page_focus_pending: false,
            asked: false,
            shown_tab: None,
            icons: std::collections::HashMap::new(),
            custom: None,
            split: 0.5,
            answered: None,
            pointer: None,
            held: None,
            last_press: None,
            composing: String::new(),
        }
    }
}

impl BrowserView {
    /// The panel shows another browser: keep only what is the user's choice.
    pub(super) fn leave_page(&mut self) {
        *self = Self {
            split: self.split,
            asked: self.asked,
            ..Self::default()
        };
    }
}

/// The two halves of the split and the gap between them.
fn split_rects(area: Rect, share: f32, gap: f32) -> (Rect, Rect) {
    let room = (area.width() - gap).max(0.0);
    let least = MIN_SPLIT_PART.min(room * 0.5);
    let left = (room * share).clamp(least, room - least).round();
    let edge = area.left() + left;
    (
        Rect::from_min_max(area.min, egui::pos2(edge, area.bottom())),
        Rect::from_min_max(egui::pos2(edge + gap, area.top()), area.max),
    )
}

/// How many pixels an image may differ from the area it was asked to fill:
/// pages have whole points, and Chrome rounds its window.
const ROUNDED_PIXELS: f32 = 4.0;

/// The page image centered in `area` without distortion, never enlarged.
fn page_rect(area: Rect, page: egui::Vec2) -> Rect {
    if page.x < 1.0 || page.y < 1.0 {
        return area;
    }
    let scale = (area.width() / page.x).min(area.height() / page.y).min(1.0);
    Rect::from_center_size(area.center(), page * scale)
}

/// `shown` moved and sized so that each pixel of the `image` drawn there
/// covers one of the screen, when it is that size but for rounding.
fn on_pixels(shown: Rect, image: [usize; 2], density: f32) -> Rect {
    let size = egui::vec2(image[0] as f32, image[1] as f32) / density;
    let off = (size - shown.size()).abs() * density;
    if off.x > 1.0 || off.y > 1.0 {
        return shown;
    }
    let corner = (shown.min.to_vec2() * density).round() / density;
    Rect::from_min_size(corner.to_pos2(), size)
}

/// Where the page's image goes. A page asked to fill `area` keeps its pixels:
/// what Chrome rounds up beyond the area is cut off by [`cut_to`].
pub(super) fn image_rect(area: Rect, page: egui::Vec2, image: [usize; 2], density: f32) -> Rect {
    let size = egui::vec2(image[0] as f32, image[1] as f32) / density;
    let off = (size - area.size()).abs() * density;
    if off.x <= ROUNDED_PIXELS && off.y <= ROUNDED_PIXELS {
        let corner = (area.min.to_vec2() * density).round() / density;
        return Rect::from_min_size(corner.to_pos2(), size);
    }
    on_pixels(page_rect(area, page), image, density)
}

/// The part of an image drawn on `image` that is inside `area`, and which part
/// of the texture that is.
pub(super) fn cut_to(area: Rect, image: Rect) -> (Rect, Rect) {
    let seen = image.intersect(area);
    let part = |at: Pos2| ((at - image.min) / image.size()).to_pos2();
    (seen, Rect::from_min_max(part(seen.min), part(seen.max)))
}

/// `image`, with pixels left out evenly when a side is over `max`.
fn fit_texture(image: Arc<egui::ColorImage>, max: usize) -> Arc<egui::ColorImage> {
    let [width, height] = image.size;
    let step = width.max(height).div_ceil(max.max(1));
    if step <= 1 {
        return image;
    }
    let size = [width.div_ceil(step), height.div_ceil(step)];
    let pixels = image
        .pixels
        .chunks(width)
        .step_by(step)
        .flat_map(|row| row.iter().step_by(step).copied())
        .collect();
    Arc::new(egui::ColorImage::new(size, pixels))
}

impl Workbench {
    pub(crate) fn browser_id(&self, part: &str) -> egui::Id {
        egui::Id::unique(("made-browser", self.pane_id(), part.to_owned()))
    }

    /// Where the icon goes on a terminal card, while the browser is hidden. A
    /// plain shell has it only for a browser that an agent run there opened, or
    /// while a question, a download or a failure waits.
    pub(crate) fn browser_button_rect(&self, card: Rect) -> Option<Rect> {
        let shown = self.browser().is_available()
            && (!self.terminal_target().is_shell() || self.browser().needs_button())
            && self.browser().layout() == BrowserLayout::Hidden
            && card.width() > 120.0;
        shown.then(|| {
            Rect::from_min_size(
                egui::pos2(
                    card.right() - BUTTON_INSET - BUTTON_SIDE,
                    card.top() + BUTTON_INSET,
                ),
                egui::Vec2::splat(BUTTON_SIDE),
            )
        })
    }

    /// Where the switch between terminal and chat goes: left of the desktop
    /// control and the globe, or in the place of those that are hidden.
    pub(crate) fn mode_switch_rect(&self, card: Rect) -> Option<Rect> {
        self.mode_switch()?;
        let globe = self.browser_button_rect(card);
        let beside = self.desktop_button_rect(card, globe).or(globe);
        let right = beside.map_or(card.right() - BUTTON_INSET, |it| it.left() - 2.0);
        (card.width() > 120.0).then(|| {
            Rect::from_min_size(
                egui::pos2(right - BUTTON_SIDE, card.top() + BUTTON_INSET),
                egui::Vec2::splat(BUTTON_SIDE),
            )
        })
    }

    /// Whether the agent whose conversation the tab shows is at work, if known.
    pub(crate) fn agent_answers(&self) -> Option<bool> {
        use crate::session_map::SessionActivity;
        let shown = self.browser_conversation()?;
        let program = super::integration(shown.agent)?.session_program()?;
        match crate::ui::tab_session_state(self, program).0? {
            SessionActivity::Busy => Some(true),
            SessionActivity::Idle => Some(false),
            SessionActivity::Attention => None,
        }
    }

    /// Whether that agent uses its browser now.
    fn browser_in_use(&mut self) -> bool {
        if !self.browser().page().running {
            return false;
        }
        let (in_use, ended) = self.browser().in_use(|| self.agent_answers());
        if ended.is_some() {
            self.browser_mut().view.answered = ended;
        }
        in_use
    }

    /// The icon that opens the browser. A dot says that one is running, and the
    /// globe turns and the dot pulses while the agent uses it.
    pub(crate) fn browser_button_ui(&mut self, ui: &mut Ui, rect: Rect) {
        let running = self.browser().page().running;
        let in_use = self.browser_in_use();
        let mut button = ui.new_child(UiBuilder::new().max_rect(rect));
        let action = theme::globe_action(
            &mut button,
            self.browser_id("open"),
            match (in_use, running) {
                (true, _) => "Agent Browser (in use by the agent)",
                (_, true) => "Agent Browser (running)",
                _ => "Agent Browser",
            },
            in_use,
            BUTTON_SIDE,
            theme::BG_HEADER,
        );
        if running {
            let color = if in_use {
                crate::ui::busy_dot_color(ui)
            } else {
                theme::ACCENT
            };
            let center = rect.right_top() + egui::vec2(-4.0, 4.0);
            ui.painter().circle_filled(center, DOT_RADIUS, color);
        }
        if action.activated {
            let browser = self.browser_mut();
            browser.set_layout(BrowserLayout::Full);
            browser.view.address_focus_pending = !running;
            browser.view.page_focus_pending = running;
            self.sync_terminal_visibility(ui.ctx());
            ui.ctx().request_repaint();
        }
    }

    /// The left area while no file is open over the terminal.
    pub(crate) fn terminal_and_browser(&mut self, ui: &mut Ui, layout: &Layout, prompt_open: bool) {
        let area = ui.available_rect_before_wrap();
        match self.browser().layout() {
            BrowserLayout::Hidden => self.terminal_card(ui, layout, prompt_open),
            BrowserLayout::Full => self.browser_card(ui, area, layout, prompt_open),
            BrowserLayout::Split => {
                let gap = layout.pane_gap;
                let share = self.browser().view.split;
                let (left, right) = split_rects(area, share, gap);
                let grip = Rect::from_min_max(left.right_top(), right.left_bottom())
                    .expand2(egui::vec2(1.0, 0.0));
                let id = self.browser_id("splitter");
                let response = ui.interact(grip, id, Sense::click_and_drag());
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Splitter, true, "Resize browser")
                });
                if response.has_focus() {
                    ui.memory_mut(|memory| {
                        let filter = egui::EventFilter {
                            horizontal_arrows: true,
                            ..Default::default()
                        };
                        memory.set_focus_lock_filter(id, filter);
                    });
                    let step = ui.input(|input| {
                        f32::from(input.key_pressed(Key::ArrowRight))
                            - f32::from(input.key_pressed(Key::ArrowLeft))
                    });
                    let share = &mut self.browser_mut().view.split;
                    *share = (*share + step * 0.05).clamp(0.1, 0.9);
                }
                if response.hovered() || response.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if response.hovered() || response.dragged() || response.has_focus() {
                    ui.painter().rect_filled(
                        theme::splitter_capsule_rect(grip.center()),
                        CornerRadius::same(1),
                        theme::splitter_capsule_color(1.0, response.dragged()),
                    );
                }
                if response.dragged() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let room = (area.width() - gap).max(1.0);
                        self.browser_mut().view.split =
                            ((pos.x - gap * 0.5 - area.left()) / room).clamp(0.1, 0.9);
                    }
                }
                let mut terminal = ui.new_child(
                    UiBuilder::new()
                        .max_rect(left)
                        .id_salt(("made-browser-split", self.pane_id())),
                );
                self.terminal_card(&mut terminal, layout, prompt_open);
                self.browser_card(ui, right, layout, prompt_open);
            }
        }
    }

    fn browser_card(&mut self, ui: &mut Ui, area: Rect, layout: &Layout, blocked: bool) {
        let page = self.browser().page();
        let turn = self.page_turn(ui, &page);
        let (card, below) = above_turn_bar(area, turn.as_ref());
        if let Some(turn) = &turn {
            self.turn_bar(ui, below, turn, [None; 2], !blocked);
        }
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(card)
                .id_salt(("made-browser-card", self.pane_id())),
        );
        let ui = &mut child;
        ui.set_clip_rect(card.intersect(ui.clip_rect()));
        theme::paint_card(ui.painter(), card, layout, theme::BG_CARD);
        let row = egui::vec2(card.width(), layout.card_header_height);
        let header = Rect::from_min_size(card.min, row);
        let toolbar = Rect::from_min_size(header.left_bottom(), row);
        paint_card_header(ui, header.union(toolbar), layout, theme::BG_HEADER);
        self.browser_header(ui, header, layout, &page);
        if self.browser().feedback.is_some() {
            self.feedback_toolbar(ui, toolbar, layout, &page);
        } else {
            self.browser_toolbar(ui, toolbar, layout, &page);
        }
        let top = toolbar.bottom();
        let body = Rect::from_min_max(
            egui::pos2(card.left() + 1.0, top),
            card.max - egui::vec2(1.0, 1.0),
        );
        let radius = layout.card_radius.saturating_sub(1);
        self.browser_page(ui, body, radius, &page, blocked);
        theme::paint_card_border(ui, card, layout);
    }

    /// The browser's tabs and, at the end, what Made does with the panel.
    fn browser_header(&mut self, ui: &mut Ui, header: Rect, layout: &Layout, page: &PageState) {
        let content = header.shrink2(egui::vec2(layout.header_padding_x, 0.0));
        let shown = self.browser().layout();
        let mut right = ui.new_child(
            UiBuilder::new()
                .max_rect(content.with_max_x(header.right() - BUTTON_INSET))
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 4.0;
        let mut target = None;
        let chat = self.mode() == crate::tab_mode::TabMode::Chat;
        let (beside, alone, alone_running) = if chat {
            (
                "Chat and browser",
                "Chat only",
                "Chat only (the browser stays open)",
            )
        } else {
            (
                "Terminal and browser",
                "Terminal only",
                "Terminal only (the browser stays open)",
            )
        };
        // Each control goes there and back in one place: the first one, where the
        // globe is without the panel, between the browser and what it covers,
        // and the second between the browser alone and both.
        let back = (
            "terminal",
            if chat {
                theme::IconGlyph::Chat
            } else {
                theme::IconGlyph::Terminal
            },
            if page.running { alone_running } else { alone },
            BrowserLayout::Hidden,
        );
        let share = if shown == BrowserLayout::Split {
            (
                "share",
                theme::IconGlyph::FullPane,
                "Browser only",
                BrowserLayout::Full,
            )
        } else {
            let glyph = if chat {
                theme::IconGlyph::SplitChat
            } else {
                theme::IconGlyph::SplitTerminal
            };
            ("share", glyph, beside, BrowserLayout::Split)
        };
        for (part, glyph, label, layout) in [back, share] {
            let action = theme::icon_action(
                &mut right,
                self.browser_id(part),
                glyph,
                label,
                false,
                BUTTON_SIDE,
                theme::BG_HEADER,
            );
            if action.activated {
                target = Some(layout);
            }
        }
        let mut quit = false;
        if page.running {
            // Apart from the views: it ends what they only show.
            let (line, _) = right.allocate_exact_size(egui::vec2(9.0, 16.0), Sense::hover());
            right.painter().vline(
                line.center().x,
                line.y_range(),
                egui::Stroke::new(1.0, theme::BORDER),
            );
            quit = theme::icon_action_toned(
                &mut right,
                self.browser_id("quit"),
                theme::IconGlyph::Power,
                "Close browser (ends its pages and sign-ins)",
                theme::ERROR,
                24.0,
                theme::BG_HEADER,
            )
            .activated;
        }
        let tabs = Rect::from_min_max(
            egui::pos2(content.left() - 4.0, content.top()),
            egui::pos2(right.min_rect().left() - 12.0, content.bottom()),
        );
        let commented = self.browser().feedback.as_ref().map(|it| it.tab.clone());
        match commented {
            None => self.browser_tabs(ui, tabs, page),
            Some(tab) => self.commented_tab(ui, tabs, tab.as_ref()),
        }

        if quit {
            self.browser_mut().quit();
            target = Some(BrowserLayout::Hidden);
        }
        if let Some(target) = target {
            self.browser_mut().set_layout(target);
            self.sync_terminal_visibility(ui.ctx());
            if target == BrowserLayout::Hidden {
                self.request_terminal_focus(ui.ctx());
            }
            ui.ctx().request_repaint();
        }
    }

    /// Where the page is, as in any browser.
    fn browser_toolbar(&mut self, ui: &mut Ui, toolbar: Rect, layout: &Layout, page: &PageState) {
        let content = toolbar.shrink2(egui::vec2(layout.header_padding_x, 0.0));
        let ids = ["back", "forward", "reload"].map(|part| self.browser_id(part));
        // In the columns of the header's controls. The comment has the corner,
        // whatever else there is room for.
        let mut right = ui.new_child(
            UiBuilder::new()
                .max_rect(content.with_max_x(toolbar.right() - BUTTON_INSET))
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 4.0;
        let commenting = theme::icon_action_enabled(
            &mut right,
            self.browser_id("comment"),
            theme::IconGlyph::Annotate,
            "Comment on this page",
            false,
            BUTTON_SIDE,
            theme::BG_HEADER,
            super::can_comment(page) && self.browser().view.image.is_some(),
        )
        .activated;
        let in_use = self.browser_in_use();
        if content.width() >= SCHEME_ROOM {
            self.page_scheme_button(&mut right, page);
        }
        if content.width() >= NAME_ROOM {
            self.browser_name_button(&mut right, page);
        }
        self.page_size_button(&mut right, page, content.width(), in_use);
        let shown = ui
            .ctx()
            .animate_bool_with_time(self.browser_id("in-use"), in_use, 0.2);
        // Without room for the words the dot goes into the address field, which
        // must stay whatever the agent does.
        let words = content.width() >= IN_USE_LABEL_ROOM;
        if shown > 0.0 && words {
            right.add_space(8.0);
            in_use_label(&mut right, shown);
            right.add_space(4.0);
        }
        // Beside the address, which it opens.
        let outside = made_platform::open_url::validate_url(&page.url).ok();
        // The narrowest panel has no room for it beside the address.
        // Nor would `localhost` be the same computer there for an SSH tab.
        let external = content.width() >= EXTERNAL_ROOM
            && !self.terminal_target().is_remote()
            && theme::icon_action_enabled(
                &mut right,
                self.browser_id("external"),
                theme::IconGlyph::OpenExternal,
                "Open in your browser (the agent has no access there)",
                false,
                BUTTON_SIDE,
                theme::BG_HEADER,
                outside.is_some(),
            )
            .activated;
        let right_edge = right.min_rect().left() - 8.0;

        let mut left = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    content.min,
                    egui::pos2(right_edge.max(content.left()), content.bottom()),
                ))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        left.spacing_mut().item_spacing.x = 4.0;
        for (id, glyph, label) in [
            (ids[0], theme::IconGlyph::Back, "Back"),
            (ids[1], theme::IconGlyph::Forward, "Forward"),
        ] {
            let action = theme::icon_action_enabled(
                &mut left,
                id,
                glyph,
                label,
                false,
                24.0,
                theme::BG_HEADER,
                page.running,
            );
            if action.activated {
                if glyph == theme::IconGlyph::Back {
                    self.browser().back();
                } else {
                    self.browser().forward();
                }
            }
        }
        let reload = theme::refresh_icon_action(
            &mut left,
            ids[2],
            "Reload page",
            24.0,
            theme::BG_HEADER,
            page.running,
            page.busy,
        );
        if reload.activated {
            self.browser().reload();
        }
        self.address_field(&mut left, page, in_use && !words);

        if commenting {
            self.browser_mut().start_feedback();
            self.browser_mut().view.page_focus_pending = true;
            ui.ctx().request_repaint();
        }
        if external {
            if let Some(url) = outside {
                self.apply_url_effect(crate::url_open::UrlEffect::Open(url));
            }
        }
    }

    fn address_field(&mut self, ui: &mut Ui, page: &PageState, in_use: bool) {
        let width = ui.available_width() - 4.0;
        if width < 40.0 {
            return;
        }
        let id = self.browser_id("address");
        let focused = ui.memory(|memory| memory.has_focus(id));
        let view = &mut self.browser_mut().view;
        if !focused && !page.busy && page.running {
            let shown = if page.url == "about:blank" {
                ""
            } else {
                page.url.as_str()
            };
            if view.address != shown {
                shown.clone_into(&mut view.address);
            }
        }
        let (field, _) = ui.allocate_exact_size(egui::vec2(width, ADDRESS_HEIGHT), Sense::hover());
        ui.painter()
            .rect_filled(field, CornerRadius::same(4), theme::BG_SELECTED);
        let mut room = field.shrink2(egui::vec2(8.0, 0.0));
        if in_use {
            let dot = Rect::from_center_size(
                egui::pos2(room.right() - DOT_RADIUS, room.center().y),
                egui::Vec2::splat(12.0),
            );
            room.max.x -= 12.0;
            let color = crate::ui::busy_dot_color(ui);
            ui.painter().circle_filled(dot.center(), DOT_RADIUS, color);
            let response = ui.interact(dot, self.browser_id("in-use-dot"), Sense::hover());
            tell_in_use(response);
        }
        let width = room.width();
        let view = &mut self.browser_mut().view;
        let mut inside = ui.new_child(
            UiBuilder::new()
                .max_rect(room)
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        inside.spacing_mut().interact_size.y = ADDRESS_HEIGHT;
        // The usual color is the field's own.
        inside.visuals_mut().selection.bg_fill = ADDRESS_SELECTION;
        let response = inside.add(
            egui::TextEdit::singleline(&mut view.address)
                .id(id)
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .align(egui::Align2::LEFT_CENTER)
                .hint_text("Enter an address, such as localhost:3000")
                .text_color(theme::TEXT_PRIMARY)
                .desired_width(width)
                .clip_text(true)
                .font(FontId::proportional(12.5)),
        );
        let text = view.address.clone();
        response.widget_info(|| egui::WidgetInfo::text_edit(true, "", text.clone(), "Address"));
        if std::mem::take(&mut view.address_focus_pending) {
            response.request_focus();
        }
        if response.gained_focus() {
            view.address_entered = true;
        }
        if view.address_entered && !ui.input(|input| input.pointer.any_down()) {
            view.address_entered = false;
            if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                if state
                    .cursor
                    .char_range()
                    .is_none_or(|range| range.is_empty())
                {
                    let all = egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(text.chars().count()),
                    );
                    state.cursor.set_char_range(Some(all));
                    state.store(ui.ctx(), id);
                    ui.ctx().request_repaint();
                }
            }
        }
        let entered = response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        if response.changed() && page.error.is_some() {
            self.browser_mut().clear_error();
        }
        if entered {
            let opened = self.browser_mut().open(&text);
            let view = &mut self.browser_mut().view;
            view.page_focus_pending = opened;
            view.address_focus_pending = !opened;
        }
    }

    fn browser_page(
        &mut self,
        ui: &mut Ui,
        body: Rect,
        radius: u8,
        page: &PageState,
        blocked: bool,
    ) {
        let density = ui.ctx().pixels_per_point();
        // The agent goes on with a page that the user comments on.
        if self.browser().feedback.is_none() {
            let browser = self.browser();
            match browser.sizing(|sizing| sizing.update(body.size(), Instant::now())) {
                Some(Ok(Some((width, height)))) => browser.set_viewport(width, height),
                Some(Err(wait)) => ui.ctx().request_repaint_after(wait),
                Some(Ok(None)) | None => {}
            }
            let waits = [browser.update_scheme(page), browser.update_name(page)];
            for wait in waits.into_iter().flatten() {
                ui.ctx().request_repaint_after(wait);
            }
        }
        if let Some(image) = self.browser_mut().take_frame() {
            // The agent may set any page size; egui refuses a larger texture.
            let image = fit_texture(image, ui.input(|input| input.max_texture_side));
            let view = &mut self.browser_mut().view;
            view.image = Some(Arc::clone(&image));
            match view.texture.as_mut() {
                Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                None => {
                    view.texture = Some(ui.ctx().load_texture(
                        "made-browser-page",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
        }
        if !page.running {
            self.browser_mut().view.texture = None;
            self.browser_mut().view.image = None;
        }
        if self.browser().feedback.is_some() {
            self.feedback_page(ui, body, radius, blocked);
            return;
        }
        if let Some(text) = self.browser().take_copied() {
            ui.ctx().copy_text(text);
        }

        let mut page_area = body;
        if let Some(dialog) = &page.dialog {
            page_area.min.y = self.dialog_band(ui, body, dialog);
        } else {
            // A download that failed explains why no Chrome is found.
            let trouble: Vec<&str> = [&page.notice, &page.error]
                .into_iter()
                .filter_map(Option::as_deref)
                .collect();
            if !trouble.is_empty() {
                page_area.min.y = self.error_band(ui, body, &trouble.join(" "), page.repair);
            }
        }
        if page.dialog.is_none() {
            self.browser_mut().view.answer = None;
        }
        if matches!(page.setup, Some(Setup::Ask | Setup::Send)) {
            self.browser_question(ui, page_area);
            return;
        }
        let texture = self.browser().view.texture.as_ref();
        let texture = texture.map(|texture| (texture.id(), texture.size()));
        let Some((texture, pixels)) = texture.filter(|_| page.size.x >= 1.0) else {
            let message = match page.setup {
                Some(setup @ (Setup::Download(done, total) | Setup::Sending(done, total))) => {
                    let bar = Rect::from_center_size(
                        page_area.center() + egui::vec2(0.0, 20.0),
                        egui::vec2(220.0_f32.min(page_area.width() * 0.8), 4.0),
                    );
                    let share = done as f32 / total.max(1) as f32;
                    let filled = Rect::from_min_size(
                        bar.min,
                        egui::vec2(bar.width() * share.min(1.0), bar.height()),
                    );
                    let radius = CornerRadius::same(2);
                    ui.painter().rect_filled(bar, radius, theme::BG_SELECTED);
                    ui.painter().rect_filled(filled, radius, theme::ACCENT);
                    if done < total {
                        let doing = match setup {
                            Setup::Sending(..) => "Sending the browser to the server",
                            _ if self.browser().server_question().is_some() => {
                                "Downloading the browser on the server"
                            }
                            _ => "Downloading the browser",
                        };
                        format!("{doing}: {done} of {total} MB")
                    } else {
                        "Preparing the browser…".to_owned()
                    }
                }
                // The notice above says why there is no page.
                _ if page.repair.is_some() && !page.busy => String::new(),
                _ if page.busy || page.running => "Opening…".to_owned(),
                _ => "Enter an address above, or ask the agent to open a page.".to_owned(),
            };
            let mut job = egui::text::LayoutJob::simple(
                message,
                FontId::proportional(12.5),
                theme::TEXT_TERTIARY,
                (page_area.width() - 24.0).max(0.0),
            );
            job.halign = Align::Center;
            let galley = ui.painter().layout_job(job);
            let top = page_area.center() - egui::vec2(0.0, galley.size().y * 0.5);
            ui.painter().galley(top, galley, theme::TEXT_TERTIARY);
            if !blocked {
                // It takes the focus right away, so that a page that arrives
                // later never takes it from the terminal.
                self.page_response(ui, page_area);
            }
            return;
        };
        let image = image_rect(page_area, page.size, pixels, density);
        let (seen, part) = cut_to(page_area, image);
        paint_page(ui, body, radius, texture, seen, part);
        if blocked {
            return;
        }
        if page.dialog.is_some() {
            // It keeps the keyboard, which would else go to the terminal.
            let id = self.page_response(ui, image).id;
            // Tab reaches the answers; Escape does not leave.
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        escape: true,
                        ..Default::default()
                    },
                );
            });
        } else {
            self.page_input(ui, image, page.size);
        }
    }

    /// Bring the question about a download to a user who hid the browser, once:
    /// the agent waits for the answer. The keyboard stays where it is.
    pub(crate) fn show_browser_question(&mut self, ctx: &egui::Context) {
        let asks = self.browser().asks();
        if !std::mem::replace(&mut self.browser_mut().view.asked, asks) && asks {
            if self.browser().layout() == BrowserLayout::Hidden {
                self.browser_mut().set_layout(BrowserLayout::Split);
                self.sync_terminal_visibility(ctx);
            }
            ctx.request_repaint();
        }
    }

    /// Ask once before Google's browser is downloaded.
    fn browser_question(&mut self, ui: &mut Ui, area: Rect) {
        let width = (area.width() - 32.0).clamp(0.0, 420.0);
        let top = area.top() + ((area.height() - 220.0) * 0.4).max(8.0);
        let mut ui = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    egui::pos2(area.center().x - width * 0.5, top),
                    egui::pos2(area.center().x + width * 0.5, area.bottom()),
                ))
                .layout(egui::Layout::top_down(Align::Min)),
        );
        egui::ScrollArea::vertical()
            .id_salt(self.browser_id("question"))
            .show(&mut ui, |ui| self.browser_question_text(ui));
    }

    fn browser_question_text(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 10.0;
        if let Some(question) = self.browser().server_question() {
            self.server_question_text(ui, &question);
            return;
        }
        ui.label(
            RichText::new("Download a browser for Made?")
                .size(15.0)
                .color(theme::TEXT_PRIMARY),
        );
        for text in [
            "Made and your agent use Chrome for Testing, Google's Chrome for testing and \
             automation. It is downloaded from Google once (about 200 MB, 400 MB on disk) and \
             kept up to date. It stays apart from your own Chrome.",
            "Open only sites you trust in it. By downloading it you accept Google's terms.",
        ] {
            ui.label(RichText::new(text).size(12.5).color(theme::TEXT_SECONDARY));
        }
        self.terms_link(ui);
        let mut answer = None;
        let mut buttons = |ui: &mut Ui| {
            for (label, download) in [
                ("Accept and download", true),
                ("Use my installed Chrome", false),
            ] {
                if button(ui, label).clicked() {
                    answer = Some(download);
                }
            }
        };
        if ui.available_width() < 340.0 {
            buttons(ui);
        } else {
            ui.horizontal(buttons);
        }
        if let Some(download) = answer {
            self.browser_mut().choose_chrome(download);
        }
    }

    fn terms_link(&mut self, ui: &mut Ui) {
        if ui
            .link(RichText::new("Read Google's terms").size(12.5))
            .clicked()
        {
            if let Ok(url) = made_platform::open_url::validate_url(TERMS_URL) {
                self.apply_url_effect(crate::url_open::UrlEffect::Open(url));
            }
        }
    }

    /// Ask once per server before anything is brought there.
    fn server_question_text(&mut self, ui: &mut Ui, question: &ServerQuestion) {
        let server = &question.server;
        ui.label(
            RichText::new(format!("Use the browser on {server}?"))
                .size(15.0)
                .color(theme::TEXT_PRIMARY),
        );
        let copies = question.send.map(|megabytes| {
            format!("Made copies agent-browser ({megabytes} MB) to your data folder there and keeps it for \
                     later.")
        });
        let downloads = question.download.then(|| {
            "The server downloads Chrome for Testing from Google to your home folder there (about \
             200 MB, 400 MB on disk), apart from any other Chrome, and keeps it up to date. By \
             downloading it you accept Google's terms."
                .to_owned()
        });
        let brings: Vec<String> = copies.into_iter().chain(downloads).collect();
        let texts = [
            "Pages open on the server, so that localhost is the server's.".to_owned(),
            brings.join(" "),
            "Open only sites you trust in it. In some containers, and as root, Chrome runs without \
             its sandbox."
                .to_owned(),
        ];
        for text in texts {
            ui.label(RichText::new(text).size(12.5).color(theme::TEXT_SECONDARY));
        }
        if question.download {
            self.terms_link(ui);
        }
        if let Some(failure) = &question.failure {
            let text = format!("{}.", sanitize_display(failure, 300).trim_end_matches('.'));
            ui.label(RichText::new(text).size(12.5).color(theme::ERROR));
        }
        let label = if question.download {
            "Accept and download"
        } else {
            "Send to server"
        };
        if button(ui, label).clicked() {
            self.browser_mut().choose_chrome(true);
        }
    }

    /// The page as a control that can hold the keyboard.
    pub(super) fn page_response(&mut self, ui: &mut Ui, area: Rect) -> egui::Response {
        let id = self.browser_id("page");
        let response = ui.interact(area, id, Sense::click_and_drag());
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Browser page"));
        if response.is_pointer_button_down_on()
            || std::mem::take(&mut self.browser_mut().view.page_focus_pending)
        {
            response.request_focus();
        }
        // As in the terminal, F6 leaves.
        if response.has_focus() && ui.input(|input| input.key_pressed(Key::F6)) {
            response.surrender_focus();
            if self.terminal_on_screen() {
                self.request_terminal_focus(ui.ctx());
            } else {
                self.browser_mut().view.address_focus_pending = true;
            }
            ui.ctx().request_repaint();
        }
        response
    }

    fn page_input(&mut self, ui: &mut Ui, image: Rect, size: egui::Vec2) {
        let response = self.page_response(ui, image);
        let id = response.id;
        let focused = response.has_focus();
        if focused {
            // Tab, the arrows and Escape belong to the page.
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        }
        self.compose(ui, image, focused);
        let to_page = |pos: Pos2| {
            let at = (pos - image.min) / image.size() * size;
            (
                f64::from(at.x.clamp(0.0, size.x)).round(),
                f64::from(at.y.clamp(0.0, size.y)).round(),
            )
        };
        let hovered = response.contains_pointer();
        let events = ui.input(|input| input.events.clone());
        for (index, event) in events.iter().enumerate() {
            match event {
                Event::PointerMoved(pos) => {
                    let modifiers = modifier_bits(ui.input(|input| input.modifiers));
                    let view = &mut self.browser_mut().view;
                    let held = view.held;
                    if (hovered || held.is_some()) && view.pointer != Some(*pos) {
                        view.pointer = Some(*pos);
                        let (x, y) = to_page(*pos);
                        self.browser().input(json!({
                            "type": "input_mouse", "eventType": "mouseMoved",
                            "x": x, "y": y, "button": held.map_or("none", button_name),
                            "modifiers": modifiers,
                        }));
                    }
                }
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => self.page_button(to_page(*pos), *pos, *button, *pressed, *modifiers, hovered),
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                    ..
                } if hovered => {
                    let step = match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 40.0,
                        egui::MouseWheelUnit::Page => size.y,
                    };
                    let (x, y) = to_page(response.hover_pos().unwrap_or(image.center()));
                    self.browser().input(json!({
                        "type": "input_mouse", "eventType": "mouseWheel",
                        "x": x, "y": y,
                        "deltaX": f64::from(-delta.x * step),
                        "deltaY": f64::from(-delta.y * step),
                        "modifiers": modifier_bits(*modifiers),
                    }));
                }
                Event::Copy if focused => self.browser().copy_selection(),
                Event::Cut if focused => {
                    self.browser().cut_selection();
                }
                _ if focused => {
                    if matches!(
                        event,
                        Event::Key {
                            key: Key::Enter,
                            pressed: true,
                            ..
                        }
                    ) {
                        self.browser().check_dialog();
                    }
                    for value in keyboard_events(event, events.get(index + 1)) {
                        self.browser().input(value);
                    }
                }
                _ => {}
            }
        }
        // Not while something else is dragged over the page.
        if response.hovered() || self.browser().view.held.is_some() {
            ui.set_cursor_icon(self.browser().pointer());
        }
    }

    /// Take text from input methods and dead keys while the page has the
    /// keyboard, as the terminal does. The page does not tell where its cursor
    /// is, so what is composed shows where the user last clicked.
    fn compose(&mut self, ui: &Ui, image: Rect, focused: bool) {
        let view = &mut self.browser_mut().view;
        if !focused {
            view.composing.clear();
            return;
        }
        ui.input(|input| {
            for event in &input.events {
                match event {
                    Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                        text.clone_into(&mut view.composing);
                    }
                    Event::Ime(_) => view.composing.clear(),
                    _ => {}
                }
            }
        });
        let clicked = view.last_press.map(|(_, at, _)| at);
        let at = clicked
            .filter(|at| image.contains(*at))
            .unwrap_or_else(|| image.left_bottom() + egui::vec2(8.0, -24.0));
        let cursor_rect = Rect::from_min_size(at, egui::vec2(1.0, 18.0));
        ui.ctx().output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: image,
                cursor_rect,
                should_interrupt_composition: false,
            });
        });
        if !view.composing.is_empty() {
            let text = ui.painter().layout_no_wrap(
                view.composing.clone(),
                FontId::proportional(13.0),
                theme::TEXT_PRIMARY,
            );
            let back = Rect::from_min_size(at, text.size()).expand2(egui::vec2(4.0, 2.0));
            // Over the page's image, which is painted already.
            ui.painter()
                .rect_filled(back, CornerRadius::same(3), theme::BG_SELECTED);
            ui.painter().galley(at, text, theme::TEXT_PRIMARY);
        }
    }

    fn page_button(
        &mut self,
        (x, y): (f64, f64),
        pos: Pos2,
        button: PointerButton,
        pressed: bool,
        modifiers: Modifiers,
        hovered: bool,
    ) {
        let view = &mut self.browser_mut().view;
        let clicks = if pressed {
            if !hovered {
                return;
            }
            let now = Instant::now();
            let clicks = match view.last_press {
                Some((at, last, count))
                    if now.duration_since(at) < DOUBLE_CLICK && last.distance(pos) < 4.0 =>
                {
                    count % 3 + 1
                }
                _ => 1,
            };
            view.last_press = Some((now, pos, clicks));
            view.held = Some(button);
            clicks
        } else {
            // Only the release of a press the page got.
            if view.held != Some(button) {
                return;
            }
            view.held = None;
            view.last_press.map_or(1, |(_, _, count)| count)
        };
        self.browser().input(json!({
            "type": "input_mouse",
            "eventType": if pressed { "mousePressed" } else { "mouseReleased" },
            "x": x, "y": y, "button": button_name(button), "clickCount": clicks,
            "modifiers": modifier_bits(modifiers),
        }));
        if !pressed {
            self.browser().check_dialog();
        }
    }

    /// The browser's tabs: of one width, which shrinks as they become many, and
    /// scrolled once they are at their smallest.
    fn browser_tabs(&mut self, ui: &mut Ui, area: Rect, page: &PageState) {
        // The first tab is there before the browser is.
        let waiting = [PageTab::empty()];
        let tabs = if page.running && !page.tabs.is_empty() {
            page.tabs.as_slice()
        } else {
            &waiting
        };
        let count = tabs.len() as f32;
        let room = (area.width() - TAB_HEIGHT - TAB_GAP).max(0.0);
        let width = (room / count - TAB_GAP).clamp(TAB_WIDTH.min, TAB_WIDTH.max);
        let all = (count * (width + TAB_GAP)).min(room);
        let active = tabs.iter().find(|tab| tab.active).map(|tab| tab.id.clone());
        let arrived = self.browser().view.shown_tab != active;
        let row = Rect::from_center_size(
            egui::pos2(area.left() + all * 0.5, area.center().y),
            egui::vec2(all, TAB_HEIGHT),
        );
        let mut strip = ui.new_child(UiBuilder::new().max_rect(row));
        // A taller row would push the tabs down, off the "+" beside them.
        strip.spacing_mut().interact_size.y = TAB_HEIGHT;
        egui::ScrollArea::horizontal()
            .id_salt(self.browser_id("tabs"))
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut strip, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = TAB_GAP;
                    for tab in tabs {
                        // Chrome never closes its last tab: quitting does.
                        self.browser_tab(ui, tab, width, page.running, tabs.len() > 1);
                        if tab.active && arrived {
                            ui.scroll_to_cursor(None);
                        }
                    }
                });
            });
        let view = &mut self.browser_mut().view;
        view.shown_tab = active;
        view.icons.retain(|address, _| {
            let shown = |tab: &PageTab| tab.icon.as_ref().is_some_and(|i| i.address == *address);
            tabs.iter().any(shown)
        });
        if !page.running {
            return;
        }
        let mut end = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_center_size(
                    egui::pos2(row.right() + TAB_HEIGHT * 0.5, row.center().y),
                    egui::Vec2::splat(TAB_HEIGHT),
                ))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        let new = theme::icon_action(
            &mut end,
            self.browser_id("new-tab"),
            theme::IconGlyph::Plus,
            "New tab",
            false,
            TAB_HEIGHT,
            theme::BG_HEADER,
        );
        if new.activated {
            self.browser().new_tab();
            let view = &mut self.browser_mut().view;
            view.address.clear();
            view.address_focus_pending = true;
        }
    }

    /// Only the tab of the page that the user comments on, which stays the same
    /// whatever the agent opens meanwhile.
    fn commented_tab(&mut self, ui: &mut Ui, area: Rect, tab: Option<&PageTab>) {
        let Some(tab) = tab else { return };
        let width = area.width().min(TAB_WIDTH.max);
        let row = Rect::from_center_size(
            egui::pos2(area.left() + width * 0.5, area.center().y),
            egui::vec2(width, TAB_HEIGHT),
        );
        let mut strip = ui.new_child(UiBuilder::new().max_rect(row));
        self.browser_tab(&mut strip, tab, width, false, false);
    }

    /// One tab: Made's own in shape, in the header's tones instead of green.
    fn browser_tab(&mut self, ui: &mut Ui, tab: &PageTab, width: f32, live: bool, closes: bool) {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, TAB_HEIGHT), Sense::hover());
        let title = sanitize_display(&tab.title, 300);
        let id = self.browser_id(&format!("tab-{}", tab.id));
        let response = ui.interact(rect, id, if live { Sense::click() } else { Sense::hover() });
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Tab, live, tab.active, title.clone())
        });
        let close_rect = Rect::from_center_size(
            egui::pos2(rect.right() - 13.0, rect.center().y),
            egui::Vec2::splat(TAB_HEIGHT),
        );
        let close = closes.then(|| {
            let close = ui.interact(
                close_rect,
                self.browser_id(&format!("close-{}", tab.id)),
                Sense::click(),
            );
            close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close tab"));
            close
        });
        let over_close = close.as_ref().is_some_and(egui::Response::hovered);
        let hovered = live && (response.hovered() || over_close);
        let fill = if tab.active {
            theme::BG_SELECTED
        } else if hovered {
            theme::BG_HOVER
        } else {
            egui::Color32::TRANSPARENT
        };
        let radius = CornerRadius::same(6);
        ui.painter().rect_filled(rect, radius, fill);
        let color = if tab.active || hovered {
            theme::TEXT_PRIMARY
        } else {
            theme::inactive_tab_text()
        };
        let close_focused = close.as_ref().is_some_and(egui::Response::has_focus);
        let close_shown = close.is_some() && (tab.active || hovered || close_focused);
        let end = if close_shown {
            close_rect.left() + 1.0
        } else {
            rect.right() - 10.0
        };
        let icon_rect = Rect::from_center_size(
            egui::pos2(rect.left() + 17.0, rect.center().y),
            egui::Vec2::splat(TAB_ICON),
        );
        match &tab.icon {
            Some(icon) => {
                let view = &mut self.browser_mut().view;
                let texture = view.icons.entry(icon.address.clone()).or_insert_with(|| {
                    ui.ctx().load_texture(
                        "made-browser-icon",
                        egui::ImageData::Color(icon.image.clone()),
                        egui::TextureOptions::LINEAR,
                    )
                });
                let size = texture.size_vec2();
                let size = size * (TAB_ICON / size.x.max(size.y).max(1.0));
                ui.painter().image(
                    texture.id(),
                    Rect::from_center_size(icon_rect.center(), size),
                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            None => theme::paint_icon(ui.painter(), icon_rect, theme::IconGlyph::Globe, color),
        }
        let start = icon_rect.right() + 6.0;
        // Cut at the end, where a title says the least.
        let galley = ui.painter().layout_job(theme::ellipsized_job(
            title.clone(),
            FontId::proportional(theme::TAB_FONT_SIZE),
            color,
            (end - start).max(0.0),
        ));
        ui.painter().galley(
            egui::pos2(start, rect.center().y - galley.size().y * 0.5),
            galley,
            color,
        );
        if response.has_focus() {
            theme::paint_focus_ring(ui, rect, radius, theme::BG_HEADER);
        }
        if let Some(close) = close {
            if close_shown {
                ui.painter().text(
                    close_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "×",
                    FontId::proportional(theme::CLOSE_GLYPH_SIZE),
                    if over_close {
                        theme::ERROR
                    } else {
                        theme::inactive_icon_color()
                    },
                );
            }
            if close_focused {
                theme::paint_inside_focus_ring(
                    ui.painter(),
                    close_rect.shrink(1.0),
                    CornerRadius::same(4),
                );
            }
            if close.on_hover_text("Close tab").clicked() || response.middle_clicked() {
                self.browser().close_tab(&tab.id);
                return;
            }
        }
        if response.clicked() && !tab.active {
            self.browser().select_tab(&tab.id);
        }
        if live && !over_close {
            let address = sanitize_display(&tab.url, 300);
            response.on_hover_text(if address.is_empty() || address == "about:blank" {
                title
            } else {
                format!("{title}\n{address}")
            });
        }
    }

    /// What went wrong, with what may help. Returns where it ends.
    fn error_band(&mut self, ui: &mut Ui, body: Rect, error: &str, repair: Option<Repair>) -> f32 {
        let repair = repair.unwrap_or_default();
        let libraries = self.browser().libraries_command(error);
        let error = match &libraries {
            Some(_) => format!("{error}. Run the install command in a shell on the server."),
            None => error.to_owned(),
        };
        let actions = usize::from(repair.download)
            + usize::from(repair.installed)
            + usize::from(libraries.is_some());
        let mut dismissed = false;
        let mut download = false;
        let mut installed = false;
        let bottom = band(ui, body, &error, theme::ERROR, actions, |ui, last| {
            if last {
                dismissed = theme::icon_action(
                    ui,
                    self.browser_id("dismiss-error"),
                    theme::IconGlyph::Close,
                    "Dismiss",
                    false,
                    24.0,
                    theme::BG_CARD,
                )
                .activated;
                return;
            }
            if repair.installed {
                let label = "Use my installed Chrome";
                installed = button(ui, label).clicked();
            }
            if let Some(command) = &libraries {
                if button(ui, "Copy install command").clicked() {
                    ui.ctx().copy_text(command.clone());
                }
            }
            if repair.download {
                let label = "Download browser";
                download = button(ui, label).clicked();
            }
        });
        if dismissed {
            self.browser_mut().clear_error();
        } else if download {
            self.browser().reinstall();
        } else if installed {
            self.browser().use_installed();
        }
        bottom
    }

    /// The page's `confirm` or `prompt`, which blocks it until it is answered.
    /// Returns where it ends.
    fn dialog_band(&mut self, ui: &mut Ui, body: Rect, dialog: &PageDialog) -> f32 {
        let mut accept = false;
        let mut dismiss = false;
        let text = format!("The page asks: {}", dialog.message);
        let actions = 2 + usize::from(dialog.prompt.is_some());
        let bottom = band(ui, body, &text, theme::TEXT_PRIMARY, actions, |ui, last| {
            if last {
                return;
            }
            accept |= button(ui, "OK").clicked();
            dismiss = button(ui, "Cancel").clicked();
            if let Some(suggested) = &dialog.prompt {
                let id = self.browser_id("answer");
                let width = (ui.available_width() - 8.0).clamp(40.0, 200.0);
                let answer = self
                    .browser_mut()
                    .view
                    .answer
                    .get_or_insert_with(|| suggested.clone());
                let field = ui.add(
                    egui::TextEdit::singleline(answer)
                        .id(id)
                        .desired_width(width)
                        .font(FontId::proportional(12.5)),
                );
                accept |= field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            }
        });
        if accept {
            let answer = self.browser_mut().view.answer.take();
            self.browser().accept_dialog(answer);
        } else if dismiss {
            self.browser().dismiss_dialog();
        }
        if accept || dismiss {
            self.browser_mut().view.page_focus_pending = true;
        }
        bottom
    }
}

/// Tell a user who sees the page that the agent works on it, `shown` of the
/// way.
fn in_use_label(ui: &mut Ui, shown: f32) {
    const PAD: f32 = 8.0;
    let text = ui.painter().layout_no_wrap(
        IN_USE_LABEL.to_owned(),
        FontId::proportional(11.5),
        theme::TEXT_PRIMARY,
    );
    let full = PAD * 2.0 + DOT_RADIUS * 2.0 + 6.0 + text.size().x;
    let size = egui::vec2(full * shown, ADDRESS_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, CornerRadius::same(4), theme::ACCENT_TINT);
    let dot = rect.left_center() + egui::vec2(PAD + DOT_RADIUS, 0.0);
    painter.circle_filled(dot, DOT_RADIUS, crate::ui::busy_dot_color(ui));
    let at = dot + egui::vec2(DOT_RADIUS + 6.0, -text.size().y * 0.5);
    painter.galley(at, text, theme::TEXT_PRIMARY);
    tell_in_use(response);
}

fn tell_in_use(response: egui::Response) {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, IN_USE_LABEL));
    response.on_hover_text(format!(
        "{IN_USE_LABEL}: what you do on the page now may get in its way"
    ));
}

/// The `part` of the page's image in `seen`, which fills the card down to its
/// round corners.
pub(super) fn paint_page(
    ui: &Ui,
    body: Rect,
    radius: u8,
    texture: egui::TextureId,
    seen: Rect,
    part: Rect,
) {
    let round = |corner: Pos2, inside: Pos2| {
        if (corner - inside).length() < 1.0 {
            radius
        } else {
            0
        }
    };
    let radius = CornerRadius {
        nw: 0,
        ne: 0,
        sw: round(body.left_bottom(), seen.left_bottom()),
        se: round(body.right_bottom(), seen.right_bottom()),
    };
    ui.painter().add(
        egui::epaint::RectShape::filled(seen, radius, egui::Color32::WHITE)
            .with_texture(texture, part),
    );
}

/// A button that never breaks its label.
pub(super) fn button(ui: &mut Ui, label: &str) -> egui::Response {
    let (id, enabled) = (ui.scope_id().with(label), ui.is_enabled());
    let button = theme::secondary_action(ui, id, label, 24.0, enabled, theme::BG_CARD).response;
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    button
}

/// A notice at the top of `body`: a few lines of `text`, and `add` for
/// its actions, laid out from the right, or from the left under the text. It is
/// called with `true` for the end
/// of the first line, and with `false` for the `actions`, which go under the
/// text where both do not fit beside each other. Returns the lower edge.
pub(super) fn band(
    ui: &mut Ui,
    body: Rect,
    text: &str,
    color: egui::Color32,
    actions: usize,
    mut add: impl FnMut(&mut Ui, bool),
) -> f32 {
    let row = |ui: &mut Ui, rect: Rect| {
        let layout = egui::Layout::right_to_left(Align::Center);
        let mut row = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
        row.spacing_mut().item_spacing.x = 6.0;
        row
    };
    let inner = body.shrink2(egui::vec2(10.0, 0.0));
    let first = Rect::from_min_size(inner.min, egui::vec2(inner.width(), BAND_HEIGHT));
    let mut end = row(ui, first);
    add(&mut end, true);
    let stacked = actions > 0 && body.width() < BAND_STACKS_BELOW;
    if !stacked {
        add(&mut end, false);
    }
    let used = end.min_rect();
    let right = if used.width() > 0.5 {
        used.left() - 8.0
    } else {
        inner.right()
    };
    let text = sanitize_display(text, 500);
    let mut job = egui::text::LayoutJob::simple(
        text.clone(),
        FontId::proportional(12.0),
        color,
        (right - inner.left()).max(0.0),
    );
    job.wrap.max_rows = BAND_LINES;
    let galley = ui.painter().layout_job(job);
    let height = galley.size().y;
    let elided = galley.elided;
    let area = Rect::from_min_size(
        egui::pos2(
            inner.left(),
            body.top() + ((BAND_HEIGHT - height) * 0.5).max(5.0),
        ),
        egui::vec2((right - inner.left()).max(0.0), height),
    );
    let mut label = ui.new_child(UiBuilder::new().max_rect(area));
    let label = label.add(egui::Label::new(galley));
    if elided {
        label.on_hover_text(text);
    }
    let mut bottom = (area.bottom() + 5.0).max(first.bottom());
    if stacked {
        let under = Rect::from_min_max(egui::pos2(inner.left(), bottom), inner.max);
        let mut under = ui.new_child(UiBuilder::new().max_rect(under));
        under.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
            add(ui, false);
        });
        bottom = under.min_rect().bottom() + 6.0;
    }
    bottom
}

fn button_name(button: PointerButton) -> &'static str {
    match button {
        PointerButton::Primary => "left",
        PointerButton::Secondary => "right",
        PointerButton::Middle => "middle",
        PointerButton::Extra1 => "back",
        PointerButton::Extra2 => "forward",
    }
}

fn modifier_bits(modifiers: Modifiers) -> u8 {
    u8::from(modifiers.alt)
        | u8::from(modifiers.ctrl) << 1
        | u8::from(modifiers.mac_cmd) << 2
        | u8::from(modifiers.shift) << 3
}

/// What a keyboard event of the focused page sends to it.
/// `next` is the event after it: the text that the key types, if any.
fn keyboard_events(event: &Event, next: Option<&Event>) -> Vec<Value> {
    match event {
        Event::Text(typed) | Event::Paste(typed) | Event::Ime(egui::ImeEvent::Commit(typed))
            if !typed.is_empty() =>
        {
            text_events(typed)
        }
        Event::Key {
            key,
            physical_key,
            pressed,
            modifiers,
            ..
        } => {
            let typed = match next {
                Some(Event::Text(typed)) if *pressed => Some(typed.as_str()),
                _ => None,
            };
            key_events(*key, *physical_key, *pressed, *modifiers, typed)
        }
        _ => Vec::new(),
    }
}

/// Typed or pasted text in small pieces: the browser ignores an event with
/// more than three UTF-16 units. It also ignores a lone line break, and one
/// sent as Enter would submit a form, so a line break joins a neighbor.
pub(crate) fn text_events(text: &str) -> Vec<Value> {
    let units = |piece: &str| piece.encode_utf16().count();
    let mut pieces: Vec<String> = Vec::new();
    for character in text.replace("\r\n", "\n").replace('\r', "\n").chars() {
        match pieces.last_mut() {
            Some(last) if last == "\n" || (character == '\n' && units(last) < 3) => {
                last.push(character);
            }
            _ => pieces.push(character.to_string()),
        }
    }
    if let [.., before, last] = pieces.as_mut_slice() {
        if last == "\n" && before.ends_with('\n') {
            before.pop();
            last.push('\n');
        }
    }
    pieces
        .into_iter()
        .map(|text| json!({"type": "input_keyboard", "eventType": "char", "text": text}))
        .collect()
}

fn key_events(
    key: Key,
    physical: Option<Key>,
    pressed: bool,
    modifiers: Modifiers,
    typed: Option<&str>,
) -> Vec<Value> {
    let Some((mut name, mut code, number)) = dom_key(key, modifiers.shift) else {
        return Vec::new();
    };
    // `key` is the character and `code` the place on the keyboard, which only
    // the US layout ties together.
    if let Some(typed) = typed.filter(|typed| typed.chars().count() == 1) {
        typed.clone_into(&mut name);
    }
    if let Some((_, place, _)) = physical.and_then(|key| dom_key(key, false)) {
        code = place;
    }
    let mut event = json!({
        "type": "input_keyboard",
        "eventType": if pressed { "keyDown" } else { "keyUp" },
        "key": name, "code": code,
        "windowsVirtualKeyCode": number,
        "modifiers": modifier_bits(modifiers),
    });
    // Characters arrive as text events; Enter has none.
    if pressed && key == Key::Enter {
        event["text"] = "\r".into();
    }
    if pressed {
        let mac = PlatformFamily::current() == PlatformFamily::MacOs;
        if let Some(command) = editing_command(key, modifiers, mac) {
            event["commands"] = json!([command]);
        }
    }
    vec![event]
}

/// The editing command of a shortcut that a page does not derive from the key
/// alone. On macOS the system does that for most of them.
fn editing_command(key: Key, modifiers: Modifiers, mac: bool) -> Option<String> {
    if modifiers.command {
        match (key, modifiers.shift) {
            (Key::A, _) => return Some("selectAll".to_owned()),
            (Key::Z, false) => return Some("undo".to_owned()),
            (Key::Z, true) => return Some("redo".to_owned()),
            _ => {}
        }
    }
    if !mac || modifiers.ctrl {
        return None;
    }
    let moves = match (key, modifiers.mac_cmd, modifiers.alt) {
        (Key::Backspace, true, false) => return Some("deleteToBeginningOfLine".to_owned()),
        (Key::Backspace, false, true) => return Some("deleteWordBackward".to_owned()),
        (Key::Delete, false, true) => return Some("deleteWordForward".to_owned()),
        (Key::ArrowLeft, true, false) => "moveToBeginningOfLine",
        (Key::ArrowRight, true, false) => "moveToEndOfLine",
        (Key::ArrowUp, true, false) => "moveToBeginningOfDocument",
        (Key::ArrowDown, true, false) => "moveToEndOfDocument",
        (Key::ArrowLeft, false, true) => "moveWordLeft",
        (Key::ArrowRight, false, true) => "moveWordRight",
        _ => return None,
    };
    let selects = if modifiers.shift {
        "AndModifySelection"
    } else {
        ""
    };
    Some(format!("{moves}{selects}"))
}

/// The character of a punctuation key without and with Shift, its place and
/// its number, as on a US keyboard. egui names some by what Shift makes them.
fn punctuation(key: Key) -> Option<(&'static str, &'static str, &'static str, u32)> {
    Some(match key {
        Key::Semicolon => (";", ":", "Semicolon", 186),
        Key::Colon => (":", ":", "Semicolon", 186),
        Key::Equals => ("=", "+", "Equal", 187),
        Key::Plus => ("+", "+", "Equal", 187),
        Key::Comma => (",", "<", "Comma", 188),
        Key::Minus => ("-", "_", "Minus", 189),
        Key::Period => (".", ">", "Period", 190),
        Key::Slash => ("/", "?", "Slash", 191),
        Key::Questionmark => ("?", "?", "Slash", 191),
        Key::Backtick => ("`", "~", "Backquote", 192),
        Key::OpenBracket => ("[", "{", "BracketLeft", 219),
        Key::OpenCurlyBracket => ("{", "{", "BracketLeft", 219),
        Key::Backslash => ("\\", "|", "Backslash", 220),
        Key::Pipe => ("|", "|", "Backslash", 220),
        Key::CloseBracket => ("]", "}", "BracketRight", 221),
        Key::CloseCurlyBracket => ("}", "}", "BracketRight", 221),
        Key::Quote => ("'", "\"", "Quote", 222),
        Key::Exclamationmark => ("!", "!", "Digit1", 49),
        _ => return None,
    })
}

/// DOM `key`, `code` and legacy key code of an egui key.
fn dom_key(key: Key, shift: bool) -> Option<(String, String, u32)> {
    let named = |name: &str, number: u32| Some((name.to_owned(), name.to_owned(), number));
    if let Some((plain, shifted, code, number)) = punctuation(key) {
        let name = if shift { shifted } else { plain };
        return Some((name.to_owned(), code.to_owned(), number));
    }
    match key {
        Key::Enter => named("Enter", 13),
        Key::Tab => named("Tab", 9),
        Key::Backspace => named("Backspace", 8),
        Key::Delete => named("Delete", 46),
        Key::Escape => named("Escape", 27),
        Key::ArrowLeft => named("ArrowLeft", 37),
        Key::ArrowUp => named("ArrowUp", 38),
        Key::ArrowRight => named("ArrowRight", 39),
        Key::ArrowDown => named("ArrowDown", 40),
        Key::Home => named("Home", 36),
        Key::End => named("End", 35),
        Key::PageUp => named("PageUp", 33),
        Key::PageDown => named("PageDown", 34),
        Key::Space => Some((" ".to_owned(), "Space".to_owned(), 32)),
        _ => {
            let name = key.name();
            let mut chars = name.chars();
            let first = chars.next()?;
            if chars.next().is_none() && first.is_ascii_alphanumeric() {
                let upper = first.to_ascii_uppercase();
                let code = if first.is_ascii_digit() {
                    format!("Digit{first}")
                } else {
                    format!("Key{upper}")
                };
                let shown = if shift {
                    upper
                } else {
                    first.to_ascii_lowercase()
                };
                return Some((shown.to_string(), code, u32::from(upper)));
            }
            let number = name.strip_prefix('F')?.parse::<u32>().ok()?;
            (1..=12)
                .contains(&number)
                .then(|| (name.to_owned(), name.to_owned(), 111 + number))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_split_keeps_both_halves_usable() {
        let area = Rect::from_min_size(egui::pos2(4.0, 40.0), egui::vec2(1000.0, 600.0));
        let (left, right) = split_rects(area, 0.5, 4.0);
        assert_eq!((left.width(), right.width()), (498.0, 498.0));
        assert_eq!(right.right(), area.right());
        let (left, _) = split_rects(area, 0.05, 4.0);
        assert_eq!(left.width(), MIN_SPLIT_PART);
        let narrow = Rect::from_min_size(Pos2::ZERO, egui::vec2(304.0, 100.0));
        let (left, right) = split_rects(narrow, 0.9, 4.0);
        assert_eq!((left.width(), right.width()), (150.0, 150.0));
    }

    #[test]
    fn a_page_of_another_size_keeps_its_proportions() {
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 400.0));
        assert_eq!(
            page_rect(area, egui::vec2(800.0, 400.0)).size(),
            egui::vec2(400.0, 200.0)
        );
        assert_eq!(
            page_rect(area, egui::vec2(100.0, 200.0)).size(),
            egui::vec2(100.0, 200.0)
        );
    }

    #[test]
    fn a_page_of_the_panels_size_is_drawn_pixel_by_pixel() {
        // 701 points are 1051.5 pixels here.
        let body = Rect::from_min_size(egui::pos2(5.3, 9.0), egui::vec2(701.4, 500.0));
        let shown = on_pixels(page_rect(body, egui::vec2(701.0, 500.0)), [1051, 750], 1.5);
        assert!((shown.size() * 1.5 - egui::vec2(1051.0, 750.0)).length() < 0.01);
        let corner = shown.min.to_vec2() * 1.5;
        assert!((corner - corner.round()).length() < 0.01);
        // Another size stays scaled.
        assert_eq!(on_pixels(body, [800, 600], 1.5), body);

        // Chrome on Linux adds rows below a page of 700 by 500 points.
        let body = Rect::from_min_size(egui::pos2(6.0, 10.0), egui::vec2(700.0, 500.0));
        let image = image_rect(body, egui::vec2(700.0, 501.3), [1050, 752], 1.5);
        assert_eq!(image.min, body.min);
        assert!((image.size() * 1.5 - egui::vec2(1050.0, 752.0)).length() < 0.01);
        let (seen, part) = cut_to(body, image);
        assert_eq!(seen, body);
        assert_eq!((part.min, part.max.x), (Pos2::ZERO, 1.0));
        assert!((part.max.y - 750.0 / 752.0).abs() < 1e-5);
        // A smaller page that the agent set is centered, whole.
        let small = image_rect(body, egui::vec2(400.0, 300.0), [600, 450], 1.5);
        assert!((small.center() - body.center()).length() < 1.0);
        assert_eq!(cut_to(body, small).0, small);
    }

    #[test]
    fn a_page_over_the_texture_limit_is_reduced() {
        let image = Arc::new(egui::ColorImage::filled([5000, 30], egui::Color32::RED));
        assert_eq!(fit_texture(image.clone(), 8192).size, [5000, 30]);
        let reduced = fit_texture(image, 2048);
        assert_eq!(reduced.size, [1667, 10]);
        assert_eq!(reduced.pixels.len(), 16670);
    }

    #[test]
    fn typing_sends_text_and_keys_the_page_understands() {
        let typed = keyboard_events(&Event::Text("á".to_owned()), None);
        assert_eq!(typed[0]["eventType"], "char");
        assert_eq!(typed[0]["text"], "á");
        let pieces = |text: &str| -> Vec<String> {
            let text = text_events(text);
            let piece = |event: &Value| event["text"].as_str().unwrap().to_owned();
            text.iter().map(piece).collect()
        };
        assert_eq!(pieces("ab\r\nc"), ["a", "b\n", "c"]);
        assert_eq!(pieces("\n😀\n"), ["\n😀", "\n"]);
        assert_eq!(pieces("a\n\n\n"), ["a\n", "\n\n"]);
        assert_eq!(pieces("a\n\n\nb"), ["a\n\n", "\nb"]);
        let enter = key_events(Key::Enter, None, true, Modifiers::NONE, None);
        assert_eq!(enter[0]["text"], "\r");
        let command = Modifiers::COMMAND | Modifiers::MAC_CMD;
        let all = key_events(Key::A, None, true, command, None);
        assert_eq!(all[0]["commands"][0], "selectAll");
        assert_eq!(all[0]["code"], "KeyA");
        assert_eq!(all[0]["modifiers"], 4);
        assert!(all[0].get("text").is_none());
        // `/` of a US keyboard, and `;` of a Brazilian one, where `/` is.
        let slash = key_events(Key::Slash, Some(Key::Slash), true, Modifiers::NONE, None);
        assert_eq!(
            (&slash[0]["key"], &slash[0]["code"]),
            (&json!("/"), &json!("Slash"))
        );
        let press = Event::Key {
            key: Key::Semicolon,
            physical_key: Some(Key::Slash),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        };
        let shifted = keyboard_events(&press, Some(&Event::Text(":".to_owned())));
        assert_eq!(
            (&shifted[0]["key"], &shifted[0]["code"]),
            (&json!(":"), &json!("Slash"))
        );
        let edits = |key, modifiers| editing_command(key, modifiers, true);
        assert_eq!(
            edits(Key::ArrowLeft, command).unwrap(),
            "moveToBeginningOfLine"
        );
        assert_eq!(
            edits(Key::ArrowRight, Modifiers::ALT | Modifiers::SHIFT).unwrap(),
            "moveWordRightAndModifySelection"
        );
        assert_eq!(
            edits(Key::Backspace, command).unwrap(),
            "deleteToBeginningOfLine"
        );
        assert_eq!(edits(Key::ArrowLeft, Modifiers::NONE), None);
        assert_eq!(editing_command(Key::ArrowLeft, Modifiers::ALT, false), None);
        assert_eq!(dom_key(Key::F5, false).unwrap().2, 116);
        assert_eq!(dom_key(Key::Num1, false).unwrap().1, "Digit1");
    }
}
