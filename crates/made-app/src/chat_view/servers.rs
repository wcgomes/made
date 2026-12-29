//! The MCP servers of the agent beside the message field, each with the
//! agent's own switch.

use eframe::egui::{self, Color32, CornerRadius, Id, Margin, Rect, RectAlign, Sense, Stroke, Ui};
use made_chat::{Conversation, Kept, Server, ServerState, Servers as Known, TaskState};

use super::composer::may_change;
use super::escape::one_line;
use super::item::{row_button, Cx};
use super::kit::{self, Button, Kind};
use super::request::note;
use super::{words, ChatIntent};
use crate::theme::{self, paint_line_icon, LineIcon};

const WIDTH: f32 = 372.0;
const HEAD: f32 = 30.0;
const ROW: f32 = 34.0;
const PAD: f32 = 10.0;
const SWITCH: egui::Vec2 = egui::vec2(28.0, 16.0);
/// What stands around the rows at most.
const AROUND: f32 = 150.0;

#[derive(Default)]
pub(super) struct Servers {
    /// The agent's own command asked for them.
    wanted: bool,
    /// The panel opened, and nothing of it was seen yet.
    fresh: bool,
    is_open: bool,
}

/// How a server is, in a word or two, and the color of its mark.
fn look(server: &Server) -> (String, Color32) {
    if server.is_changing() {
        let words = match (server.is_on(), server.state) {
            (false, _) => "Turning off…",
            (true, ServerState::Off) => "Turning on…",
            (true, _) => "Connecting…",
        };
        return (words.to_owned(), theme::INFO);
    }
    let (words, color) = match server.state {
        ServerState::Connected => {
            let words = match server.tools {
                Some(1) => "1 tool".to_owned(),
                Some(count) => format!("{count} tools"),
                None => "Connected".to_owned(),
            };
            return (words, theme::SUCCESS);
        }
        ServerState::On => ("On", theme::SUCCESS),
        ServerState::Connecting => ("Connecting…", theme::INFO),
        ServerState::NeedsSignIn => ("Sign-in needed", theme::WARNING),
        ServerState::Failed => ("Failed", theme::ERROR),
        ServerState::Off => ("Off", theme::TEXT_DISABLED),
    };
    (words.to_owned(), color)
}

/// How many work, of all.
fn count(known: &Known) -> String {
    let told = |server: &Server| server.state == ServerState::On;
    let word = if known.list.iter().any(told) {
        "on"
    } else {
        "connected"
    };
    format!("{} of {} {word}", known.ready(), known.list.len())
}

/// The mark on the control: something is wrong with one of them.
fn trouble(known: &Known) -> Option<(Color32, &'static str)> {
    let any = |state| known.list.iter().any(|server| server.state == state);
    if any(ServerState::Failed) {
        Some((theme::ERROR, "one failed"))
    } else if any(ServerState::NeedsSignIn) {
        Some((theme::WARNING, "one needs a sign-in"))
    } else {
        None
    }
}

/// Whether closing the connection now would stop nothing.
fn may_reopen(conversation: &Conversation) -> bool {
    let mut tasks = conversation.tasks().iter();
    may_change(conversation)
        && conversation.requests().is_empty()
        && !tasks.any(|task| task.state == TaskState::Running)
}

impl Servers {
    /// Opens the panel at the next frame.
    pub(super) fn open(&mut self) {
        self.wanted = true;
    }

    /// Draws the control into the row of the options.
    pub(super) fn show(&mut self, ui: &mut Ui, field: Id, agent: &str, cx: &mut Cx<'_>) {
        let id = field.with("servers");
        let popup = id.with("menu");
        let Some(known) = cx.conversation.servers() else {
            return;
        };
        let wanted = std::mem::take(&mut self.wanted);
        let open = egui::Popup::is_id_open(ui.ctx(), popup);
        if known.list.is_empty() && !open && !wanted {
            return;
        }
        let (response, pressed) = trigger(ui, id, known, open, cx);
        let command = if wanted {
            Some(egui::SetOpenCommand::Bool(true))
        } else {
            pressed.then_some(egui::SetOpenCommand::Toggle)
        };
        let opened = wanted || pressed && !open;
        if opened {
            cx.intents.push(ChatIntent::ListServers);
        }
        let shown = egui::Popup::menu(&response)
            .id(popup)
            .open_memory(command)
            .align(RectAlign::TOP_START)
            .align_alternatives(&[RectAlign::TOP_END, RectAlign::BOTTOM_START])
            .gap(8.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(kit::menu_frame().inner_margin(Margin::same(6)))
            .show(|ui| {
                let screen = ui.ctx().content_rect();
                ui.set_width(WIDTH.min(screen.width() - 32.0));
                ui.spacing_mut().item_spacing.y = 1.0;
                let most = (response.rect.top() - screen.top() - 40.0 - AROUND).max(2.0 * ROW);
                // The first look at a menu measures it only: nothing in it
                // can have the keyboard.
                let opened = opened || self.fresh;
                self.fresh = opened && ui.is_sizing_pass();
                show_panel(ui, popup, known, agent, most, opened, cx);
            });
        let was_open = std::mem::replace(&mut self.is_open, shown.is_some());
        if was_open && !self.is_open {
            // The keyboard goes back to where the panel came from.
            ui.memory_mut(|memory| {
                if memory.focused().is_none() {
                    memory.request_focus(id);
                }
            });
        }
    }
}

const SIDES: f32 = 9.0;
const GAP: f32 = 7.0;
const DOT: f32 = 6.0;

/// The width of the control besides its number.
fn around(known: &Known) -> f32 {
    let dot = trouble(known).map_or(0.0, |_| GAP + DOT);
    2.0 * SIDES + 15.0 + GAP + dot
}

/// How wide the control is in its row, with the gap before it, if there is one.
pub(super) fn width(ui: &Ui, cx: &Cx<'_>) -> f32 {
    let known = cx.conversation.servers();
    known
        .filter(|known| !known.list.is_empty())
        .map_or(0.0, |known| {
            let ready = known.ready().to_string();
            let color = theme::TEXT_SECONDARY;
            let words = ui.painter().layout_no_wrap(ready, kit::font(13.0), color);
            around(known) + words.size().x + ui.spacing().item_spacing.x
        })
}

fn trigger(
    ui: &mut Ui,
    id: Id,
    known: &Known,
    open: bool,
    cx: &mut Cx<'_>,
) -> (egui::Response, bool) {
    let trouble = trouble(known);
    let color = theme::TEXT_SECONDARY;
    let ready = known.ready().to_string();
    let galley = ui.painter().layout_no_wrap(ready, kit::font(13.0), color);
    let words = galley.size();
    let size = egui::vec2(around(known) + words.x, 30.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut name = format!("MCP servers: {}", count(known));
    if let Some((_, what)) = trouble {
        name = format!("{name}, {what}");
    }
    let (response, pressed) = row_button(ui, rect, id, &name, cx);
    let response = response.on_hover_text(name);
    let radius = CornerRadius::same(9);
    if response.hovered() || response.has_focus() || open {
        ui.painter().rect_filled(rect, radius, kit::SOFT);
    }
    let center = rect.center().y;
    let at = egui::pos2(rect.left() + SIDES + 7.5, center);
    paint_line_icon(ui.painter(), at, 15.0, LineIcon::Plug, color);
    let at = egui::pos2(rect.left() + SIDES + 15.0 + GAP, center - words.y / 2.0);
    ui.painter().galley(at, galley, color);
    if let Some((color, _)) = trouble {
        let at = egui::pos2(rect.right() - SIDES - DOT / 2.0, center);
        ui.painter().circle_filled(at, DOT / 2.0, color);
    }
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    (response, pressed)
}

fn show_panel(
    ui: &mut Ui,
    id: Id,
    known: &Known,
    agent: &str,
    most: f32,
    opened: bool,
    cx: &mut Cx<'_>,
) {
    let width = ui.available_width();
    let (head, _) = ui.allocate_exact_size(egui::vec2(width, HEAD), Sense::hover());
    let at = egui::pos2(head.left() + PAD, head.center().y);
    let title = kit::bold(13.0);
    kit::text(ui, at, "MCP servers", title, theme::TEXT_PRIMARY, width);
    let faint = theme::TEXT_TERTIARY;
    if known.list.is_empty() {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, ROW), Sense::hover());
        let at = egui::pos2(rect.left() + PAD, rect.center().y);
        let words = "None is set up for this agent.";
        kit::text(ui, at, words, kit::font(13.5), faint, width);
        let mut first = opened;
        read(ui, rect, id.with("none"), words, &mut first, cx);
        return;
    }
    let at = egui::pos2(head.right() - PAD, head.center().y);
    kit::text_before(ui, at, &count(known), kit::font(12.0), faint);

    ui.spacing_mut().scroll.kinetic.rubber_band = false;
    egui::ScrollArea::vertical()
        .max_height(most)
        // The first frame of a menu has the room below the control only.
        .min_scrolled_height(most)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let mut first = opened;
            for server in &known.list {
                let id = id.with(server.id.as_str());
                show_server(ui, id, server, known.switch.is_some(), &mut first, cx);
            }
        });

    for server in &known.list {
        if let Some(error) = server.refused() {
            let name = one_line(&server.name, 60);
            let words = format!("{name} not changed. {}", words::refusal(error));
            egui::Frame::new()
                .inner_margin(Margin::symmetric(10, 5))
                .show(ui, |ui| note(ui, &words, theme::ERROR));
        }
    }
    if known.list.iter().any(|server| server.after_reopening) {
        show_reopen(ui, id.with("reopen"), cx);
    }
    if let Some(switch) = known.switch {
        let words = match switch.kept {
            Kept::UntilRestart => format!("For this folder, until {agent} restarts"),
            Kept::Project => format!("{agent} keeps this for the whole project"),
            Kept::Everywhere => format!("Saved in {agent}'s settings, for all conversations"),
        };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 31.0), Sense::hover());
        let line = Stroke::new(1.0, kit::LINE);
        ui.painter().hline(rect.x_range(), rect.top() + 3.0, line);
        let at = egui::pos2(rect.left() + PAD, rect.center().y + 2.5);
        kit::text(ui, at, &words, kit::font(11.5), faint, width - 2.0 * PAD);
    }
}

fn show_server(
    ui: &mut Ui,
    id: Id,
    server: &Server,
    can_switch: bool,
    first: &mut bool,
    cx: &mut Cx<'_>,
) {
    let size = egui::vec2(ui.available_width(), ROW);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    if ui.rect_contains_pointer(rect) {
        let color = kit::MARKED.gamma_multiply(0.5);
        ui.painter().rect_filled(rect, CornerRadius::same(8), color);
    }
    let center = rect.center().y;
    let (state, color) = look(server);
    let at = egui::pos2(rect.left() + PAD + 7.5, center);
    ui.painter().circle_filled(at, 3.5, color);
    let name = one_line(&server.name, 80);

    let error = server.error.as_ref();
    let error = error.filter(|_| server.state == ServerState::Failed && !server.is_changing());
    let error = error.map(|error| one_line(error, 400));
    let mut spoken = format!("{name}, {state}");
    if let Some(error) = &error {
        spoken = format!("{spoken}. {error}");
    }

    let mut right = rect.right() - PAD;
    if can_switch {
        let on = server.is_on();
        let place = egui::pos2(right - SWITCH.x, center - SWITCH.y / 2.0);
        let place = Rect::from_min_size(place, SWITCH);
        let switch = id.with("switch");
        hold(ui, switch, first);
        let (response, turned) = show_switch(ui, place, switch, &spoken, on, cx);
        reveal(ui, rect, &response);
        if turned {
            cx.intents.push(ChatIntent::SwitchServer {
                server: server.id.clone(),
                on: !on,
            });
        }
        right = place.left() - 9.0;
    } else {
        read(ui, rect, id.with("row"), &spoken, first, cx);
    }
    if server.can_reconnect && !server.is_changing() {
        let again = "Reconnect";
        let color = theme::TEXT_PRIMARY;
        let galley = ui
            .painter()
            .layout_no_wrap(again.to_owned(), kit::font(12.0), color);
        let size = egui::vec2(galley.size().x + 16.0, 22.0);
        let place = egui::pos2(right - size.x, center - size.y / 2.0);
        let place = Rect::from_min_size(place, size);
        let button = id.with("reconnect");
        let label = format!("Reconnect {name}");
        let (response, pressed) = row_button(ui, place, button, &label, cx);
        reveal(ui, rect, &response);
        let radius = CornerRadius::same(6);
        let lit = response.hovered() || response.has_focus();
        let fill = if lit { kit::UNLIT } else { kit::MENU_LINE };
        ui.painter().rect_filled(place, radius, fill);
        let at = egui::pos2(place.left() + 8.0, center - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
        if response.has_focus() {
            theme::paint_inside_focus_ring(ui.painter(), place, radius);
        }
        if pressed {
            cx.intents
                .push(ChatIntent::ReconnectServer(server.id.clone()));
            // This control goes away.
            let next = if can_switch { "switch" } else { "row" };
            ui.memory_mut(|memory| memory.request_focus(id.with(next)));
        }
        right = place.left() - 9.0;
    }
    let color = match server.state {
        _ if server.is_changing() => theme::TEXT_TERTIARY,
        ServerState::Failed => theme::ERROR,
        ServerState::NeedsSignIn => theme::WARNING,
        _ => theme::TEXT_TERTIARY,
    };
    let at = egui::pos2(right, center);
    let end = kit::text_before(ui, at, &state, kit::font(12.0), color) - 9.0;
    let left = rect.left() + PAD + 24.0;
    let color = if server.is_on() {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_TERTIARY
    };
    let at = egui::pos2(left, center);
    kit::text(ui, at, &name, kit::font(13.5), color, end - left);
    if let Some(error) = error {
        response.on_hover_text(error);
    }
}

/// Gives the keyboard to the first control of a panel that just opened.
fn hold(ui: &Ui, id: Id, first: &mut bool) {
    if std::mem::take(first) {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
}

/// Brings the row on screen whose control got the keyboard.
fn reveal(ui: &Ui, row: Rect, control: &egui::Response) {
    if control.gained_focus() {
        ui.scroll_to_rect_animation(row, None, egui::style::ScrollAnimation::none());
    }
}

/// A row without a control: the keyboard and a screen reader reach it too.
fn read(ui: &Ui, rect: Rect, id: Id, words: &str, first: &mut bool, cx: &mut Cx<'_>) {
    let response = ui.interact(rect, id, Sense::focusable_noninteractive());
    cx.stop(id);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, words));
    hold(ui, id, first);
    reveal(ui, rect, &response);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect, CornerRadius::same(8));
    }
}

/// Returns also whether it was turned.
fn show_switch(
    ui: &Ui,
    rect: Rect,
    id: Id,
    name: &str,
    on: bool,
    cx: &mut Cx<'_>,
) -> (egui::Response, bool) {
    // It is small: the room around it belongs to it.
    let (response, pressed) = row_button(ui, rect.expand2(egui::vec2(8.0, 8.0)), id, name, cx);
    let role = egui::Role::Switch;
    response.widget_info(|| egui::WidgetInfo::selected(role, true, on, name));
    let radius = CornerRadius::same(8);
    let lit = response.hovered() || response.has_focus();
    let (ground, knob) = if on {
        (theme::ACCENT, theme::ACCENT_TEXT)
    } else {
        (kit::UNLIT, theme::TEXT_SECONDARY)
    };
    let ground = if lit {
        ground
    } else {
        ground.gamma_multiply(0.9)
    };
    ui.painter().rect_filled(rect, radius, ground);
    let at = if on {
        rect.right() - 8.0
    } else {
        rect.left() + 8.0
    };
    ui.painter()
        .circle_filled(egui::pos2(at, rect.center().y), 6.0, knob);
    if response.has_focus() {
        theme::paint_inside_focus_ring(ui.painter(), rect.expand(3.0), CornerRadius::same(11));
    }
    (response, pressed)
}

/// Says that a change waits, with the way to have it now.
fn show_reopen(ui: &mut Ui, id: Id, cx: &mut Cx<'_>) {
    let ready = may_reopen(cx.conversation);
    let words = if ready {
        "Takes effect when the conversation reopens"
    } else {
        "Takes effect when the conversation reopens, once the agent has finished"
    };
    let button = Button::new("Reopen", Kind::Soft);
    let across = ui.available_width() - 8.0;
    let end = if ready { button.width(ui) + 18.0 } else { 10.0 };
    let font = kit::font(12.0);
    let color = theme::TEXT_SECONDARY;
    let room = (across - 36.0 - end).max(60.0);
    let galley = ui.painter().layout(words.to_owned(), font, color, room);
    let height = (galley.size().y + 16.0).max(if ready { 44.0 } else { 0.0 });
    ui.add_space(4.0);
    let size = egui::vec2(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let rect = rect.shrink2(egui::vec2(4.0, 0.0));
    let ground = theme::WARNING.gamma_multiply(0.09);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(9), ground);
    let at = egui::pos2(rect.left() + 17.5, rect.center().y);
    paint_line_icon(ui.painter(), at, 15.0, LineIcon::Clock, theme::WARNING);
    let at = egui::pos2(rect.left() + 35.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    ui.add_space(3.0);
    if ready {
        let right = egui::pos2(rect.right() - 6.0, rect.center().y);
        if button.before(ui, right, id, cx).1 {
            cx.intents.push(ChatIntent::Reopen);
            ui.close();
        }
    }
}
