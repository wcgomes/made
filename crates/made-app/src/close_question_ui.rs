//! The question at a tab that is being closed while its agent works: let it
//! work on, stop it, or leave the tab open. It hangs from the tab it is about.

use eframe::egui::{
    self, Align2, CornerRadius, FontId, Key, Modifiers, Order, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::app::{AppModel, CloseAnswer};
use crate::theme;

const WIDTH: f32 = 216.0;
const PADDING: f32 = 5.0;
const HEAD: f32 = 24.0;
const ROW: f32 = 26.0;
/// The words about quitting, below the first choice.
const WARNING: f32 = 17.0;
const RADIUS: u8 = 9;
const ARROW: f32 = 5.0;
const GAP: f32 = 3.0;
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
    let keep = "Open the conversation again to come back to it.";
    let warning = (!goes_on_without_made).then_some("Quitting Made stops it.");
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
            card(ui, width, anchor.center().x, &title, keep, warning)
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

fn card(
    ui: &mut Ui,
    width: f32,
    points_at: f32,
    title: &str,
    keep: &str,
    warning: Option<&str>,
) -> Option<CloseAnswer> {
    let more = warning.map_or(0.0, |_| WARNING);
    let height = HEAD + 3.0 * ROW + more + 2.0 * PADDING;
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
    painter.add(Shape::convex_polygon(
        points.clone(),
        theme::BG_ELEVATED,
        Stroke::NONE,
    ));
    painter.add(Shape::line(points, border));

    let content = rect.shrink(PADDING);
    let room = content.width() - 16.0;
    let title = theme::ellipsized_job(
        title,
        FontId::proportional(11.0),
        theme::TEXT_TERTIARY,
        room,
    );
    let title = painter.layout_job(title);
    let at = Pos2::new(
        content.left() + 8.0,
        content.top() + (HEAD - title.size().y) / 2.0,
    );
    painter.galley(at, title, theme::TEXT_TERTIARY);

    let keep = warning.map_or(keep.to_owned(), |warning| format!("{keep} {warning}"));
    let answers = [
        (
            "keep",
            "Keep running in background",
            Some(keep.as_str()),
            CloseAnswer::KeepRunning,
        ),
        ("stop", "Stop and close", None, CloseAnswer::Stop),
        ("cancel", "Cancel", None, CloseAnswer::Cancel),
    ];
    let ids = ["keep", "stop", "cancel"].map(close_question_id);
    // The choice shows without a ring until the keyboard moves it.
    let moved = ui.data(|data| data.get_temp(close_question_id("moved")).unwrap_or(false));
    let mut answer = None;
    for (index, (name, words, about, choice)) in answers.into_iter().enumerate() {
        // The warning stands below the choice that it is about.
        let below = if index > 0 { more } else { 0.0 };
        let top = content.top() + HEAD + index as f32 * ROW + below;
        let rect = Rect::from_min_size(
            Pos2::new(content.left(), top),
            Vec2::new(content.width(), ROW),
        );
        let mut response = ui.interact(rect, close_question_id(name), Sense::click());
        let label = about.map_or_else(|| words.to_owned(), |about| format!("{words}. {about}"));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        if let Some(about) = about {
            response = response.on_hover_text(about);
        }
        let radius = CornerRadius::same(6);
        let lit = response.hovered() || response.has_focus();
        if response.is_pointer_button_down_on() {
            painter.rect_filled(rect, radius, theme::BG_SELECTED);
        } else if lit {
            painter.rect_filled(rect, radius, theme::BG_HOVER);
        }
        if response.has_focus() && moved {
            theme::paint_inside_focus_ring(&painter, rect, radius);
        }
        let color = if lit && choice == CloseAnswer::Stop {
            theme::ERROR
        } else if lit {
            theme::TEXT_PRIMARY
        } else {
            theme::TEXT_SECONDARY
        };
        painter.text(
            Pos2::new(rect.left() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            words,
            FontId::proportional(12.0),
            color,
        );
        if response.clicked() {
            answer = Some(choice);
        }
    }
    if let Some(warning) = warning {
        painter.text(
            Pos2::new(
                content.left() + 8.0,
                content.top() + HEAD + ROW + WARNING / 2.0 - 2.0,
            ),
            Align2::LEFT_CENTER,
            warning,
            FontId::proportional(11.0),
            theme::TEXT_TERTIARY,
        );
    }
    // After the rows: they have to be known before the focus goes to one.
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
    let key = close_question_id("moved");
    ui.data_mut(|data| {
        let moved = data.get_temp_mut_or_default::<bool>(key);
        *moved = at.is_some() && (*moved || step > 0);
    });
}
