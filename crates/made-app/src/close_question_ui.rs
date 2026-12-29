//! The question at a tab that is being closed while its agent works: let it
//! work on, stop it, or leave the tab open. It hangs from the tab it is about.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Key, Modifiers, Order, Pos2, Rect, Sense, Shape,
    Stroke, StrokeKind, Ui, Vec2,
};

use crate::app::{AppModel, CloseAnswer};
use crate::theme;

const WIDTH: f32 = 320.0;
const PADDING: f32 = 8.0;
const ROW: f32 = 54.0;
const CANCEL: f32 = 32.0;
const RADIUS: u8 = 12;
const ARROW: f32 = 7.0;
const GAP: f32 = 4.0;
const FADE_SECONDS: f32 = 0.12;
const MARGIN: f32 = 8.0;

/// The id of the popover's part `name`: `keep`, `stop`, `cancel` or `card`.
pub fn close_question_id(name: &str) -> egui::Id {
    egui::Id::unique(("made-close-question", name.to_owned()))
}

/// Draws the question while there is one. `tab` is where its tab stands.
pub(crate) fn show(model: &mut AppModel, ctx: &egui::Context, tab: Option<Rect>) {
    let seen = close_question_id("seen");
    let Some(id) = model.close_question() else {
        ctx.data_mut(|data| data.remove::<crate::app::WorkspaceId>(seen));
        // The next one fades in again.
        ctx.animate_bool_with_time(close_question_id("fade"), false, 0.0);
        return;
    };
    let Some(workbench) = model.workspace(id) else {
        return;
    };
    let agent = workbench.agent_name();
    let goes_on_without_made = workbench.outlives_made();
    let title = format!("{agent} is still working");
    let keep = if goes_on_without_made {
        "Open the conversation again to come back to it."
    } else {
        "Open the conversation again to come back. Quitting Made stops it."
    };
    let screen = ctx.content_rect();
    let anchor = tab.unwrap_or_else(|| {
        Rect::from_center_size(
            Pos2::new(screen.center().x, screen.top() + 24.0),
            Vec2::ZERO,
        )
    });
    let shown = ctx.animate_bool_with_time(
        close_question_id("fade"),
        true,
        crate::ui::motion_time(ctx, FADE_SECONDS),
    );
    let width = WIDTH.min(screen.width() - 2.0 * MARGIN);
    let left = (anchor.center().x - width / 2.0)
        .min(screen.right() - MARGIN - width)
        .max(screen.left() + MARGIN);
    let top = anchor.bottom() + ARROW + GAP - (1.0 - shown) * 4.0;
    let area = egui::Area::new(close_question_id("card"))
        .order(Order::Foreground)
        .fixed_pos(Pos2::new(left, top))
        .constrain(false)
        .show(ctx, |ui| {
            ui.set_opacity(shown);
            card(ui, width, anchor.center().x, &title, keep)
        });
    let mut answer = area.inner;
    // A press elsewhere leaves the tab open, but not the one that asked.
    let first = ctx.data_mut(|data| {
        let known = data.get_temp::<crate::app::WorkspaceId>(seen);
        data.insert_temp(seen, id);
        known != Some(id)
    });
    if !first && area.response.clicked_elsewhere() {
        answer = answer.or(Some(CloseAnswer::Cancel));
    }
    if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        answer = Some(CloseAnswer::Cancel);
    }
    if let Some(answer) = answer {
        model.answer_close(answer);
        ctx.request_repaint();
    }
}

fn card(ui: &mut Ui, width: f32, points_at: f32, title: &str, keep: &str) -> Option<CloseAnswer> {
    let inner = width - 2.0 * PADDING;
    let heading = ui.painter().layout(
        title.to_owned(),
        FontId::proportional(13.0),
        theme::TEXT_PRIMARY,
        inner - 16.0,
    );
    let head = heading.size().y + 18.0;
    let height = head + 2.0 * ROW + CANCEL + 3.0 * GAP + 2.0 * PADDING;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());
    let radius = CornerRadius::same(RADIUS);
    let border = Stroke::new(1.0, theme::BORDER_CONTROL.gamma_multiply(0.6));
    let painter = ui.painter().clone();
    painter.add(theme::SHADOW_FLOAT.as_shape(rect, radius));
    painter.rect(rect, radius, theme::BG_ELEVATED, border, StrokeKind::Inside);
    let edge = f32::from(RADIUS) + ARROW;
    let tip = points_at.clamp(rect.left() + edge, rect.right() - edge);
    let foot = rect.top() + 1.0;
    let points = vec![
        Pos2::new(tip - ARROW, foot),
        Pos2::new(tip, rect.top() - ARROW),
        Pos2::new(tip + ARROW, foot),
    ];
    let clip = painter.with_clip_rect(rect.expand(24.0));
    clip.add(Shape::convex_polygon(
        points.clone(),
        theme::BG_ELEVATED,
        Stroke::NONE,
    ));
    clip.add(Shape::line(points, border));

    let content = rect.shrink(PADDING);
    painter.galley(
        content.min + Vec2::new(8.0, 7.0),
        heading,
        theme::TEXT_PRIMARY,
    );
    let row = |index: f32| {
        let top = content.top() + head + index * (ROW + GAP);
        Rect::from_min_size(Pos2::new(content.left(), top), Vec2::new(inner, ROW))
    };
    let cancel_at = Rect::from_min_size(
        Pos2::new(content.left(), content.bottom() - CANCEL),
        Vec2::new(inner, CANCEL),
    );
    let ids = ["keep", "stop", "cancel"].map(close_question_id);
    let mut answer = None;
    if option(
        ui,
        ids[0],
        row(0.0),
        ("Keep running in background", keep),
        theme::ACCENT,
        play,
    ) {
        answer = Some(CloseAnswer::KeepRunning);
    }
    let stop = ("Stop and close", "The answer and what it runs end now.");
    if option(ui, ids[1], row(1.0), stop, theme::ERROR, square) {
        answer = Some(CloseAnswer::Stop);
    }
    let response = ui.interact(cancel_at, ids[2], Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Cancel"));
    back(ui, &response, cancel_at);
    painter.text(
        cancel_at.center(),
        Align2::CENTER_CENTER,
        "Cancel",
        FontId::proportional(12.0),
        theme::TEXT_SECONDARY,
    );
    if response.clicked() {
        answer = Some(CloseAnswer::Cancel);
    }
    move_focus(ui, &ids);
    answer
}

/// The question owns the keyboard; the arrows and Tab go round in it.
fn move_focus(ui: &Ui, ids: &[egui::Id; 3]) {
    let focused = ui.memory(egui::Memory::focused);
    let at = ids.iter().position(|id| Some(*id) == focused);
    let step = ui.input_mut(|input| {
        let down = input.consume_key(Modifiers::NONE, Key::ArrowDown)
            || input.consume_key(Modifiers::NONE, Key::Tab);
        let up = input.consume_key(Modifiers::NONE, Key::ArrowUp)
            || input.consume_key(Modifiers::SHIFT, Key::Tab);
        usize::from(down) + 2 * usize::from(up)
    });
    let next = at.map_or(0, |at| (at + step) % ids.len());
    ui.memory_mut(|memory| {
        if at != Some(next) {
            memory.request_focus(ids[next]);
        }
        // It holds only from the frame after the focus came, so every frame.
        memory.set_focus_lock_filter(
            ids[next],
            egui::EventFilter {
                tab: true,
                vertical_arrows: true,
                ..Default::default()
            },
        );
    });
}

fn back(ui: &Ui, response: &egui::Response, rect: Rect) {
    let radius = CornerRadius::same(8);
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, radius, theme::BG_SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, radius, theme::BG_HOVER);
    }
    if response.has_focus() {
        let stroke = Stroke::new(1.5, theme::FOCUS);
        ui.painter()
            .rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
}

fn option(
    ui: &Ui,
    id: egui::Id,
    rect: Rect,
    (name, about): (&str, &str),
    color: Color32,
    glyph: fn(&egui::Painter, Pos2, Color32),
) -> bool {
    let response = ui.interact(rect, id, Sense::click());
    let label = format!("{name}. {about}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
    back(ui, &response, rect);
    let center = Pos2::new(rect.left() + 26.0, rect.center().y);
    let painter = ui.painter();
    painter.rect_filled(
        Rect::from_center_size(center, Vec2::splat(30.0)),
        CornerRadius::same(8),
        color.gamma_multiply(0.14),
    );
    glyph(painter, center, color);
    let left = rect.left() + 52.0;
    let name = painter.layout_no_wrap(
        name.to_owned(),
        FontId::proportional(12.5),
        theme::TEXT_PRIMARY,
    );
    let about = painter.layout(
        about.to_owned(),
        FontId::proportional(11.0),
        theme::TEXT_TERTIARY,
        rect.right() - 8.0 - left,
    );
    let top = rect.center().y - (name.size().y + 2.0 + about.size().y) / 2.0;
    let below = top + name.size().y + 2.0;
    painter.galley(Pos2::new(left, top), name, theme::TEXT_PRIMARY);
    painter.galley(Pos2::new(left, below), about, theme::TEXT_TERTIARY);
    response.clicked()
}

fn play(painter: &egui::Painter, at: Pos2, color: Color32) {
    let points = vec![
        at + Vec2::new(-3.5, -5.5),
        at + Vec2::new(5.5, 0.0),
        at + Vec2::new(-3.5, 5.5),
    ];
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

fn square(painter: &egui::Painter, at: Pos2, color: Color32) {
    let rect = Rect::from_center_size(at, Vec2::splat(10.0));
    painter.rect_filled(rect, CornerRadius::same(2), color);
}
