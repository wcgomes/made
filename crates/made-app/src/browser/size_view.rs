//! The page's size and look in the panel's toolbar, and the menus that change
//! them.

use eframe::egui::{self, Align, CornerRadius, FontId, Key, Rect, Sense, Ui, UiBuilder};
use made_platform::system_theme::SystemTheme;

use super::viewport::{PageSize, SizeChoice};
use super::{PageState, SchemeChoice};
use crate::theme::{self, IconGlyph};
use crate::tooltip;
use crate::workbench::Workbench;

/// Known sizes, as agent-browser sets them for these devices, and common
/// screens.
const KNOWN: &[(&str, &[(&str, PageSize)])] = &[
    (
        "Phones",
        &[
            ("iPhone 15, 16", (393, 852)),
            ("iPhone 16 Pro, 17", (402, 874)),
            ("Pixel 9", (412, 923)),
            ("Galaxy S25", (360, 800)),
        ],
    ),
    (
        "Tablets",
        &[("iPad", (820, 1180)), ("iPad Pro", (1024, 1366))],
    ),
    (
        "Screens",
        &[
            ("Laptop", (1280, 720)),
            ("Small desktop", (1440, 900)),
            ("Desktop", (1920, 1080)),
        ],
    ),
];
/// What a side of the user's own size may be.
const SIDE: std::ops::RangeInclusive<u32> = 240..=3840;
/// The narrowest toolbar that shows the size in words, and what more it needs
/// while it also tells that the agent uses the browser.
const WORDS_ROOM: f32 = 428.0;
const WORDS_ROOM_IN_USE: f32 = 120.0;
const MENU_WIDTH: f32 = 212.0;
const ROW: f32 = 24.0;
const AGENTS: [&str; 2] = ["Set by the agent", "Changing it may affect its work"];

/// The user's own size while it is typed.
#[derive(Debug, Clone, Default)]
pub(super) struct Custom {
    sides: [String; 2],
    refused: bool,
}

impl Custom {
    fn of((width, height): PageSize) -> Self {
        Self {
            sides: [width.to_string(), height.to_string()],
            refused: false,
        }
    }

    fn size(&self) -> Option<PageSize> {
        let side = |text: &String| text.parse().ok().filter(|side| SIDE.contains(side));
        Some((side(&self.sides[0])?, side(&self.sides[1])?))
    }
}

fn turned((width, height): PageSize) -> PageSize {
    (height, width)
}

fn text((width, height): PageSize) -> String {
    format!("{width}×{height}")
}

/// A row of the menu: a check for the current choice, a name, and a size.
fn row(
    ui: &mut Ui,
    id: egui::Id,
    (name, size): (&str, &str),
    (current, enabled): (bool, bool),
) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(MENU_WIDTH, ROW), Sense::hover());
    let mut builder = UiBuilder::new().max_rect(rect);
    if !enabled {
        builder = builder.disabled();
    }
    let response = ui.new_child(builder).interact(rect, id, Sense::click());
    let hovered = enabled && response.hovered();
    let color = if !enabled {
        theme::TEXT_DISABLED
    } else if hovered || current {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    if hovered {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), theme::BG_HOVER);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if current {
        let check = Rect::from_center_size(
            rect.left_center() + egui::vec2(14.0, 0.0),
            egui::Vec2::splat(16.0),
        );
        theme::paint_icon(ui.painter(), check, IconGlyph::Check, theme::ACCENT);
    }
    let font = FontId::proportional(11.5);
    ui.painter().text(
        rect.left_center() + egui::vec2(28.0, 0.0),
        egui::Align2::LEFT_CENTER,
        name,
        font.clone(),
        color,
    );
    let faint = if enabled {
        theme::TEXT_TERTIARY
    } else {
        theme::TEXT_DISABLED
    };
    ui.painter().text(
        rect.right_center() - egui::vec2(8.0, 0.0),
        egui::Align2::RIGHT_CENTER,
        size,
        font,
        faint,
    );
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, CornerRadius::same(6));
    }
    let label = if current {
        format!("{name} {size}, current")
    } else {
        format!("{name} {size}")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label.trim()));
    response
}

/// What to know before changing a size that the agent set.
fn agents_notice(ui: &mut Ui) {
    let space = egui::vec2(MENU_WIDTH, 46.0);
    let (rect, said) = ui.allocate_exact_size(space, Sense::hover());
    // As far from the first item as from the menu's edge.
    let card = rect.with_max_y(rect.bottom() - 4.0);
    ui.painter()
        .rect_filled(card, CornerRadius::same(6), theme::WARNING_TINT);
    // In the columns of the items' checks and names.
    let icon = egui::pos2(card.left() + 14.0, card.top() + 13.0);
    let icon = Rect::from_center_size(icon, egui::Vec2::splat(14.0));
    theme::paint_icon(ui.painter(), icon, IconGlyph::Warning, theme::WARNING);
    let lines = [
        (AGENTS[0], 13.0, theme::WARNING),
        (AGENTS[1], 29.0, theme::TEXT_SECONDARY),
    ];
    for (line, y, color) in lines {
        ui.painter().text(
            card.min + egui::vec2(28.0, y),
            egui::Align2::LEFT_CENTER,
            line,
            FontId::proportional(11.5),
            color,
        );
    }
    let name = AGENTS.join(". ");
    said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
}

impl Workbench {
    /// Whether sites are told that this is an ordinary Chrome.
    pub(super) fn browser_name_button(&mut self, ui: &mut Ui, page: &PageState) {
        let Some(ordinary) = self.browser().has_ordinary_name().filter(|_| page.running) else {
            return;
        };
        let about = if ordinary {
            "Sites are told this is an ordinary Chrome. Click to go back (reloads the page)"
        } else {
            "A site blocks this browser? Tell it this is an ordinary Chrome (reloads the page)"
        };
        let id = self.browser_id("name");
        let button = theme::icon_action(
            ui,
            id,
            IconGlyph::Person,
            about,
            ordinary,
            24.0,
            theme::BG_HEADER,
        );
        if button.activated {
            self.browser().choose_name(!ordinary, page);
            ui.ctx().request_repaint();
        }
    }

    /// Whether the page is dark or light, which opens the menu.
    pub(super) fn page_scheme_button(&mut self, ui: &mut Ui, page: &PageState) {
        let Some(choice) = self.browser().scheme().filter(|_| page.running) else {
            return;
        };
        let system = match self.browser().system_scheme() {
            Some(SystemTheme::Dark) => "system: dark",
            Some(SystemTheme::Light) => "system: light",
            None => "as the system",
        };
        let choices = [
            ("Auto", system, SchemeChoice::System),
            ("Light", "", SchemeChoice::Fixed(SystemTheme::Light)),
            ("Dark", "", SchemeChoice::Fixed(SystemTheme::Dark)),
        ];
        let now = match choice {
            SchemeChoice::System => format!("Page theme: Auto ({system})"),
            SchemeChoice::Fixed(SystemTheme::Light) => "Page theme: Light".to_owned(),
            SchemeChoice::Fixed(SystemTheme::Dark) => "Page theme: Dark".to_owned(),
        };
        let id = self.browser_id("scheme");
        let menu = self.browser_id("scheme-menu");
        let was_open = egui::Popup::is_id_open(ui.ctx(), menu);
        let fixed = choice != SchemeChoice::System;
        let button = theme::icon_action(
            ui,
            id,
            IconGlyph::Contrast,
            &now,
            fixed || was_open,
            24.0,
            theme::BG_HEADER,
        )
        .response;
        let mut chosen = None;
        egui::Popup::menu(&button)
            .id(menu)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .frame(theme::floating_frame().inner_margin(egui::Margin::same(4)))
            .show(|ui| {
                ui.set_width(MENU_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                for (name, about, listed) in choices {
                    let id = self.browser_id(&format!("scheme-{name}"));
                    let item = row(ui, id, (name, about), (choice == listed, true));
                    if choice == listed && !was_open {
                        item.request_focus();
                    }
                    if item.clicked() {
                        chosen = Some(listed);
                        ui.close();
                    }
                }
            });
        if let Some(chosen) = chosen {
            self.browser().choose_scheme(chosen);
            ui.ctx().request_repaint();
        }
        // Back to where it was opened, unless a click went elsewhere.
        if was_open
            && !egui::Popup::is_id_open(ui.ctx(), menu)
            && (chosen.is_some() || ui.input(|input| input.key_pressed(Key::Escape)))
        {
            button.request_focus();
        }
    }

    /// The size of the page, which opens the menu.
    pub(super) fn page_size_button(
        &mut self,
        ui: &mut Ui,
        page: &PageState,
        room: f32,
        in_use: bool,
    ) {
        let state = self.browser().sizing(|sizing| {
            let size = sizing.size();
            let wanted = sizing.wanted();
            size.zip(wanted)
                .map(|sizes| (sizes, sizing.is_agents(), sizing.follows_panel()))
        });
        let Some(((size, wanted), agents, follows)) = state.flatten().filter(|_| page.running)
        else {
            return;
        };
        let needed = WORDS_ROOM + if in_use { WORDS_ROOM_IN_USE } else { 0.0 };
        let shown = match (agents, follows) {
            (true, _) => format!("Agent · {}", text(size)),
            (_, true) => format!("Auto · {}", text(size)),
            _ => text(size),
        };
        let words = (room >= needed).then_some(shown.as_str());
        let about = match (agents, follows) {
            (true, _) => format!("Page size {}. {}", text(size), AGENTS.join(". ")),
            (_, true) => format!("Page size {} (follows the panel)", text(size)),
            _ => format!("Page size {}", text(size)),
        };
        let id = self.browser_id("size");
        let menu = self.browser_id("size-menu");
        let was_open = egui::Popup::is_id_open(ui.ctx(), menu);
        let button = size_button(ui, id, words, agents, was_open).on_hover_ui(|ui| {
            tooltip::begin(ui);
            tooltip::title(ui, &format!("Page size {}", text(size)), |ui, icon| {
                let color = theme::TEXT_SECONDARY;
                theme::paint_icon(ui.painter(), icon, IconGlyph::PageSize, color);
            });
            if agents {
                tooltip::warning(ui, AGENTS[0]);
                tooltip::note(ui, AGENTS[1]);
            } else if follows {
                tooltip::note(ui, "Follows the panel");
            }
        });
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &about));
        let below = ui.ctx().content_rect().bottom() - button.rect.bottom() - 24.0;
        let mut choice = None;
        egui::Popup::menu(&button)
            .id(menu)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .frame(theme::floating_frame().inner_margin(egui::Margin::same(4)))
            .show(|ui| {
                // A popup would stop at a height of its own.
                ui.set_max_height(below.max(120.0));
                egui::ScrollArea::vertical().show(ui, |ui| {
                    choice = self.size_menu(ui, wanted, (agents, follows), !was_open);
                });
            });
        if let Some(choice) = &choice {
            self.browser().sizing(|sizing| sizing.choose(*choice));
            ui.ctx().request_repaint();
        }
        if was_open && !egui::Popup::is_id_open(ui.ctx(), menu) {
            // Back to where it was opened, unless a click went elsewhere.
            if choice.is_some() || ui.input(|input| input.key_pressed(Key::Escape)) {
                button.request_focus();
            }
            self.browser_mut().view.custom = None;
        }
    }

    fn size_menu(
        &mut self,
        ui: &mut Ui,
        size: PageSize,
        (agents, follows): (bool, bool),
        opened: bool,
    ) -> Option<SizeChoice> {
        ui.set_width(MENU_WIDTH);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut chosen = None;
        if agents {
            agents_notice(ui);
        }
        let id = self.browser_id("size-auto");
        let auto = row(ui, id, ("Auto", "fits the panel"), (follows, true));
        let mut first = follows.then_some(auto.id);
        if auto.clicked() {
            chosen = Some(SizeChoice::Panel);
        }
        let mut known = follows;
        for (caption, sizes) in KNOWN {
            let end = theme::menu_section_caption(ui, caption);
            for (name, listed) in *sizes {
                // The agent may have set it too, and it may be turned.
                let current = !follows && (*listed == size || turned(*listed) == size);
                known |= current;
                let id = self.browser_id(&format!("size-{name}"));
                let item = row(ui, id, (name, &text(*listed)), (current, true));
                if current {
                    first = Some(item.id);
                }
                if item.clicked() {
                    chosen = Some(SizeChoice::Fixed(*listed));
                }
            }
            theme::paint_menu_section_rule(ui, end);
        }
        if chosen.is_some() {
            ui.close();
        }
        let end =
            theme::menu_section_caption(ui, &format!("Custom, {} to {}", SIDE.start(), SIDE.end()));
        if let Some(own) = self.custom_size(ui, size, !known) {
            chosen = Some(SizeChoice::Fixed(own));
            ui.close();
        }
        theme::paint_menu_section_rule(ui, end);
        ui.add_space(4.0);
        let to = text(turned(size));
        let to = if follows { "" } else { to.as_str() };
        let id = self.browser_id("size-rotate");
        // The menu stays, to turn it back.
        if row(ui, id, ("Rotate", to), (false, !follows)).clicked() {
            chosen = Some(SizeChoice::Fixed(turned(size)));
            self.browser_mut().view.custom = Some(Custom::of(turned(size)));
        }
        ui.add_space(4.0);
        if opened {
            let first = first.unwrap_or(auto.id);
            ui.memory_mut(|memory| memory.request_focus(first));
        }
        chosen
    }

    /// The fields for a size of the user's own. Returns it once it is entered.
    fn custom_size(&mut self, ui: &mut Ui, size: PageSize, current: bool) -> Option<PageSize> {
        let ids = ["size-width", "size-height"].map(|part| self.browser_id(part));
        let custom = &mut self.browser_mut().view.custom;
        let custom = custom.get_or_insert_with(|| Custom::of(size));
        let (area, _) = ui.allocate_exact_size(egui::vec2(MENU_WIDTH, 28.0), Sense::hover());
        if current {
            let check = Rect::from_center_size(
                area.left_center() + egui::vec2(14.0, 0.0),
                egui::Vec2::splat(16.0),
            );
            theme::paint_icon(ui.painter(), check, IconGlyph::Check, theme::ACCENT);
        }
        let mut entered = false;
        let field = egui::vec2(56.0, 22.0);
        for (index, (id, name)) in ids.into_iter().zip(["Width", "Height"]).enumerate() {
            let left = area.left() + 28.0 + index as f32 * (field.x + 16.0);
            let rect = Rect::from_min_size(egui::pos2(left, area.center().y - 11.0), field);
            let text = &mut custom.sides[index];
            ui.painter()
                .rect_filled(rect, CornerRadius::same(4), theme::BG_SELECTED);
            let mut inside = ui.new_child(
                UiBuilder::new()
                    .max_rect(rect.shrink2(egui::vec2(6.0, 0.0)))
                    .layout(egui::Layout::left_to_right(Align::Center)),
            );
            inside.spacing_mut().interact_size.y = field.y;
            let response = inside.add(
                egui::TextEdit::singleline(text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .char_limit(4)
                    .desired_width(field.x - 12.0)
                    .clip_text(true)
                    .align(egui::Align2::LEFT_CENTER)
                    .text_color(theme::TEXT_PRIMARY)
                    .font(FontId::proportional(11.5)),
            );
            if response.changed() {
                text.retain(|letter| letter.is_ascii_digit());
                custom.refused = false;
            }
            let shown = custom.sides[index].clone();
            let name = format!("{name}, {} to {}", SIDE.start(), SIDE.end());
            response.widget_info(|| egui::WidgetInfo::text_edit(true, "", shown.clone(), &name));
            let ring = if custom.refused {
                theme::ERROR
            } else if response.has_focus() {
                theme::ACCENT
            } else {
                theme::BORDER
            };
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same(4),
                egui::Stroke::new(1.0, ring),
                egui::StrokeKind::Inside,
            );
            entered |= response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        }
        ui.painter().text(
            egui::pos2(area.left() + 28.0 + field.x + 8.0, area.center().y),
            egui::Align2::CENTER_CENTER,
            "×",
            FontId::proportional(11.5),
            theme::TEXT_TERTIARY,
        );
        if entered {
            let size = custom.size();
            custom.refused = size.is_none();
            if custom.refused {
                ui.memory_mut(|memory| memory.request_focus(ids[0]));
            }
            return size;
        }
        None
    }
}

/// The size in words, or an icon where there is no room for them.
fn size_button(
    ui: &mut Ui,
    id: egui::Id,
    words: Option<&str>,
    agents: bool,
    open: bool,
) -> egui::Response {
    const HEIGHT: f32 = 24.0;
    let font = FontId::proportional(11.5);
    let measured = words.map(|words| {
        let color = egui::Color32::PLACEHOLDER;
        ui.painter().layout_no_wrap(words.to_owned(), font, color)
    });
    let width = measured.as_ref().map_or(HEIGHT, |words| {
        // The words, and the arrow after them.
        words.size().x + 8.0 + 18.0
    });
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, HEIGHT), Sense::hover());
    let response = ui.interact(rect, id, Sense::click());
    let lit = response.hovered() || open;
    let color = match (agents, lit) {
        (true, _) => theme::WARNING,
        (false, true) => theme::TEXT_PRIMARY,
        (false, false) => theme::TEXT_TERTIARY,
    };
    if lit {
        let fill = if open {
            theme::BG_SELECTED
        } else {
            theme::BG_HOVER
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    }
    match measured {
        Some(words) => {
            let at = rect.left_center() + egui::vec2(8.0, -words.size().y * 0.5);
            ui.painter()
                .galley_with_override_text_color(at, words, color);
            let arrow = Rect::from_center_size(
                rect.right_center() - egui::vec2(10.0, 0.0),
                egui::Vec2::splat(12.0),
            );
            theme::paint_icon(ui.painter(), arrow, IconGlyph::ChevronDown, color);
        }
        None => theme::paint_icon(ui.painter(), rect, IconGlyph::PageSize, color),
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        theme::paint_focus_ring(ui, rect, CornerRadius::same(6), theme::BG_HEADER);
    }
    response
}
