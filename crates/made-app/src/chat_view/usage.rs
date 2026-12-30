//! Provider quota and billing beside the composer context meter.

use std::time::{Duration, SystemTime};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Margin, Rect, Sense, Stroke, StrokeKind, Ui,
};
use jiff::tz::TimeZone;
use made_chat::{ProviderUsage, UsageBilling, UsageWindow};

use super::composer::{say, show_pair};
use super::item::{row_button, Cx};
use super::meters::Meters;
use super::{kit, words};
use crate::theme;

pub(super) const TARGET: f32 = 28.0;
pub(super) const HEIGHT: f32 = 13.0;
pub(super) const WEIGHT: f32 = 2.0;
/// How many windows are drawn. The details have all.
const TRACKS: usize = 3;
/// From one track to the next.
const STEP: f32 = 6.0;

fn share(window: &UsageWindow) -> Option<f32> {
    let percent = window.remaining_percent.filter(|value| value.is_finite())?;
    Some((percent / 100.0).clamp(0.0, 1.0) as f32)
}

fn charged(billing: Option<UsageBilling>) -> bool {
    matches!(
        billing,
        Some(
            UsageBilling::ExtraCredits
                | UsageBilling::Api
                | UsageBilling::ApiCredits
                | UsageBilling::MeteredApi
        )
    )
}

pub(super) fn available(usage: &ProviderUsage) -> bool {
    usage.windows.iter().any(|window| share(window).is_some())
        || usage.balance.is_some()
        || charged(usage.billing)
}

/// The windows from the shortest to the longest, then those of unknown length.
fn by_length(usage: &ProviderUsage) -> Vec<&UsageWindow> {
    let mut windows: Vec<_> = usage.windows.iter().collect();
    windows.sort_by_key(|window| (window.duration_minutes.is_none(), window.duration_minutes));
    windows
}

/// The windows that are drawn beside the ring, the shortest first: as many as
/// the plan has, up to [`TRACKS`]. Of more, those of 5 hours and of the week
/// come before others.
fn meters(usage: &ProviderUsage) -> Vec<&UsageWindow> {
    if matches!(
        usage.billing,
        Some(UsageBilling::Api | UsageBilling::MeteredApi)
    ) {
        return Vec::new();
    }
    let mut known = by_length(usage);
    known.retain(|window| share(window).is_some());
    if known.len() > TRACKS {
        let main = |minutes| {
            let mut windows = known.iter();
            windows.position(|window| window.duration_minutes == Some(minutes))
        };
        let main = [main(300), main(7 * 24 * 60)];
        let is_main = |at: usize| main.contains(&Some(at));
        let mut picked: Vec<_> = (0..known.len()).collect();
        picked.sort_by_key(|at| !is_main(*at));
        picked.truncate(TRACKS);
        picked.sort_unstable();
        known = picked.into_iter().map(|at| known[at]).collect();
    }
    known
}

fn triggered(usage: &ProviderUsage, window: &UsageWindow) -> bool {
    charged(usage.billing) && usage.triggered_windows.contains(&window.id)
}

fn glyph(ui: &Ui, center: egui::Pos2, usage: &ProviderUsage) {
    let meters = meters(usage);
    if meters.is_empty() {
        let color = if charged(usage.billing) {
            theme::INFO
        } else {
            theme::TEXT_TERTIARY
        };
        ui.painter()
            .text(center, Align2::CENTER_CENTER, "$", kit::bold(15.0), color);
        return;
    }
    let first = -STEP * (meters.len() - 1) as f32 / 2.0;
    for (at, window) in meters.into_iter().enumerate() {
        let offset = first + STEP * at as f32;
        let share = share(window).unwrap_or_default();
        let at = center + egui::vec2(offset, 0.0);
        if share == 0.0 && triggered(usage, window) {
            let bounds = Rect::from_center_size(at, egui::vec2(5.0, HEIGHT + WEIGHT));
            ui.painter().rect_stroke(
                bounds,
                CornerRadius::same(2),
                Stroke::new(WEIGHT, theme::INFO),
                StrokeKind::Inside,
            );
        } else {
            let bottom = at + egui::vec2(0.0, HEIGHT / 2.0);
            let top = bottom - egui::vec2(0.0, HEIGHT);
            ui.painter()
                .line_segment([top, bottom], Stroke::new(WEIGHT, kit::UNLIT));
            if share > 0.0 {
                let fill = bottom - egui::vec2(0.0, HEIGHT * share);
                ui.painter()
                    .line_segment([fill, bottom], Stroke::new(WEIGHT, filling(share)));
            }
        }
    }
}

pub(super) fn show(
    ui: &Ui,
    rect: Rect,
    limit: Rect,
    id: Id,
    usage: &ProviderUsage,
    meters: &mut Meters,
    cx: &mut Cx<'_>,
) {
    let rect = Rect::from_center_size(rect.center(), egui::Vec2::splat(TARGET));
    let (response, pressed) = row_button(ui, rect, id, "Provider usage", cx);
    let id = id.with("menu");
    let open = meters.opens(&response, id, pressed, cx.now);
    let focus = response.has_focus();
    let radius = CornerRadius::same(9);
    if response.hovered() || focus || open {
        ui.painter().rect_filled(rect, radius, kit::SOFT);
    }
    glyph(ui, rect.center(), usage);
    if focus {
        theme::paint_inside_focus_ring(ui.painter(), rect, radius);
    }
    let screen = ui.ctx().content_rect().intersect(limit);
    let margin = Margin::symmetric(14, 12);
    let frame_width = margin.sum().x;
    let width = 272.0_f32.min((screen.width() - frame_width).max(1.0));
    let left = (rect.right() - width - frame_width).max(screen.left());
    let anchor = rect.with_min_x(left);
    let height = (rect.top() - screen.top() - margin.sum().y - 8.0).max(32.0);
    let away = cx.away.is_some();
    let shown = meters
        .hold(egui::Popup::menu(&response).id(id), open)
        .anchor(anchor)
        .align(egui::RectAlign::TOP_START)
        .gap(8.0)
        .frame(kit::menu_frame().inner_margin(margin))
        .show(|ui| {
            ui.set_width(width);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| details(ui, usage, away));
        });
    if let Some(shown) = shown {
        meters.drew(ui.ctx(), shown.response.rect, pressed);
    } else if focus && !response.hovered() {
        response.show_tooltip_text("Provider usage");
    }
}

fn billing_name(billing: UsageBilling) -> &'static str {
    match billing {
        UsageBilling::Subscription => "Included usage",
        UsageBilling::ExtraCredits => "Extra usage credits",
        UsageBilling::Api => "API billing",
        UsageBilling::ApiCredits => "API credits",
        UsageBilling::MeteredApi => "Metered API billing",
    }
}

/// A balance that is there and that nothing says is in use.
fn balance_name(kind: UsageBilling) -> &'static str {
    match kind {
        UsageBilling::ExtraCredits => "Extra credits available",
        UsageBilling::ApiCredits => "API credits available",
        _ => "Available balance",
    }
}

/// How much is left, in the color that says whether that is little.
fn tone(share: f32) -> Color32 {
    match (100.0 * share).round() as u32 {
        ..=5 => theme::ERROR,
        6..=20 => theme::WARNING,
        _ => theme::TEXT_PRIMARY,
    }
}

/// The same for a track or bar.
fn filling(share: f32) -> Color32 {
    match tone(share) {
        theme::TEXT_PRIMARY => theme::ACCENT,
        color => color,
    }
}

/// When a window begins anew: how long until then, and the time.
fn renewal(reset: u64, now: u64, zone: &TimeZone) -> Option<(String, String)> {
    let at = jiff::Timestamp::from_second(i64::try_from(reset).ok()?).ok()?;
    let date = at.to_zoned_datetime(zone.clone());
    let date = date.strftime("%b %-d, %H:%M").to_string();
    let left = reset.saturating_sub(now);
    let until = match left {
        // It is read again, and until then nobody knows.
        0 => "Reset is due".to_owned(),
        1..60 => "Resets in 1 min".to_owned(),
        60..86_400 => format!("Resets in {}", words::elapsed(left).0),
        _ => match (left / 86_400, left % 86_400 / 3600) {
            (days, 0) => format!("Resets in {days} d"),
            (days, hours) => format!("Resets in {days} d {hours} h"),
        },
    };
    Some((until, date))
}

/// A thin line between what belongs together.
fn divide(ui: &mut Ui) {
    let size = egui::vec2(ui.available_width(), 17.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let line = Stroke::new(1.0, kit::LINE);
    ui.painter().hline(rect.x_range(), rect.center().y, line);
}

/// A name that is not of Made, whole on as many lines as it takes, and a value
/// at the right edge of the first.
fn show_named(
    ui: &mut Ui,
    (name, (font, color)): (&str, (FontId, Color32)),
    (value, (value_font, value_color)): (&str, (FontId, Color32)),
) {
    const LINE: f32 = 20.0;
    let painter = ui.painter().clone();
    let value_galley = painter.layout_no_wrap(value.to_owned(), value_font, value_color);
    let whole = ui.available_width();
    let room = (whole - value_galley.size().x - 8.0).max(1.0);
    let galley = painter.layout(name.to_owned(), font, color, room);
    let first = galley.rows.first().map_or(0.0, |row| row.height());
    let height = LINE + galley.size().y - first;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(whole, height), Sense::hover());
    say(&response, [name, value].join(" ").trim_end());
    let at = |left: f32, height: f32| egui::pos2(left, rect.top() + (LINE - height) / 2.0);
    let size = value_galley.size();
    painter.galley(at(rect.right() - size.x, size.y), value_galley, value_color);
    painter.galley(at(rect.left(), first), galley, color);
}

/// One window: what is left in words and as a bar, and when it begins anew.
fn show_window(ui: &mut Ui, usage: &ProviderUsage, window: &UsageWindow, now: u64) {
    let quiet = (kit::font(12.5), theme::TEXT_SECONDARY);
    let left = share(window);
    let value = left.map_or_else(String::new, |share| {
        format!("{:.0}% remaining", 100.0 * share)
    });
    let value = (
        value.as_str(),
        (kit::bold(12.5), left.map_or(quiet.1, tone)),
    );
    show_named(ui, (&window.label, quiet), value);
    if let Some(share) = left {
        let size = egui::vec2(ui.available_width(), 14.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let bar = rect.shrink2(egui::vec2(0.0, 4.0));
        let radius = CornerRadius::same(3);
        let painter = ui.painter();
        if share == 0.0 && triggered(usage, window) {
            let line = Stroke::new(1.5, theme::INFO);
            painter.rect_stroke(bar, radius, line, StrokeKind::Inside);
        } else {
            painter.rect_filled(bar, radius, kit::UNLIT);
        }
        if share > 0.0 {
            // As round as its ground, however little it is.
            let width = (share * bar.width()).max(bar.height());
            painter.rect_filled(bar.with_max_x(bar.left() + width), radius, filling(share));
        }
    }
    let small = (kit::font(12.0), theme::TEXT_TERTIARY);
    let renewal = window
        .resets_at
        .and_then(|reset| renewal(reset, now, &TimeZone::system()));
    if let Some((until, date)) = &renewal {
        show_pair(ui, 17.0, 0.0, (until, small.clone()), (date, small));
    }
    if triggered(usage, window) {
        let told = (kit::font(12.0), theme::INFO);
        let words = "This limit triggered credit use";
        show_pair(ui, 17.0, 0.0, (words, told.clone()), ("", told));
    }
}

fn details(ui: &mut Ui, usage: &ProviderUsage, away: bool) {
    ui.spacing_mut().item_spacing.y = 0.0;
    let quiet = (kit::font(12.5), theme::TEXT_SECONDARY);
    let title = (kit::bold(13.5), theme::TEXT_PRIMARY);
    let plan = usage.plan.as_deref().unwrap_or_default();
    show_named(ui, (&usage.provider, title), (plan, quiet.clone()));

    let now = SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    let resets = || usage.windows.iter().filter_map(|window| window.resets_at);
    if usage.stale || away || resets().any(|reset| reset <= now) {
        let words = "Last reported usage \u{b7} may be out of date";
        let told = (kit::font(12.0), theme::WARNING);
        show_pair(ui, 18.0, 0.0, (words, told.clone()), ("", told));
    }
    // The words change by the minute.
    let next = resets()
        .filter(|reset| *reset > now)
        .map(|reset| (reset - now) % 60 + 1);
    if let Some(next) = next.min() {
        ui.ctx().request_repaint_after(Duration::from_secs(next));
    }

    for (at, window) in by_length(usage).into_iter().enumerate() {
        ui.add_space(if at == 0 { 8.0 } else { 10.0 });
        show_window(ui, usage, window, now);
    }

    let mut rows = Vec::new();
    let strong = |color| (kit::bold(12.5), color);
    if let Some(billing) = usage.billing {
        let color = if charged(Some(billing)) {
            theme::INFO
        } else {
            theme::TEXT_PRIMARY
        };
        rows.push((billing_name(billing), "In use".to_owned(), strong(color)));
    }
    if let Some(balance) = &usage.balance {
        let in_use = usage.billing == Some(balance.kind);
        let name = if in_use {
            "Balance"
        } else {
            balance_name(balance.kind)
        };
        let amount = format!("{} {}", balance.amount, balance.unit);
        rows.push((name, amount, strong(theme::TEXT_PRIMARY)));
    } else if charged(usage.billing) && usage.billing != Some(UsageBilling::MeteredApi) {
        rows.push(("Balance", "Unavailable".to_owned(), quiet.clone()));
    }
    if let Some(enabled) = usage.fallback_enabled {
        let state = if enabled { "On" } else { "Off" };
        rows.push(("Credits after the limit", state.to_owned(), quiet.clone()));
    }
    if !rows.is_empty() {
        if usage.windows.is_empty() {
            ui.add_space(6.0);
        } else {
            divide(ui);
        }
    }
    for (name, value, look) in rows {
        show_pair(ui, 21.0, 0.0, (name, quiet.clone()), (&value, look));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: &str, minutes: Option<u64>, remaining: Option<f64>) -> UsageWindow {
        UsageWindow {
            id: id.to_owned(),
            label: id.to_owned(),
            duration_minutes: minutes,
            resets_at: None,
            remaining_percent: remaining,
        }
    }

    #[test]
    fn as_many_windows_are_drawn_as_the_plan_has_up_to_three() {
        let mut usage = ProviderUsage {
            provider: "OpenAI".to_owned(),
            plan: None,
            windows: vec![
                window("daily", Some(1_440), Some(20.0)),
                window("week", Some(10_080), Some(42.0)),
                window("short", Some(300), Some(0.0)),
                window("other", None, Some(73.0)),
            ],
            balance: None,
            billing: Some(UsageBilling::ApiCredits),
            fallback_enabled: Some(true),
            triggered_windows: vec!["short".into()],
            stale: false,
        };
        let picked = |usage: &ProviderUsage| {
            let meters = meters(usage).into_iter();
            meters.map(|window| window.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(picked(&usage), ["short", "daily", "week"]);
        assert!(triggered(&usage, &usage.windows[2]));
        assert!(!triggered(&usage, &usage.windows[1]));

        // Of more, the ones that most plans have come first.
        usage.windows.insert(0, window("hour", Some(60), Some(9.0)));
        assert_eq!(picked(&usage), ["hour", "short", "week"]);
        usage.windows.remove(0);

        usage.windows[1].remaining_percent = None;
        assert_eq!(picked(&usage), ["short", "daily", "other"]);

        usage.billing = None;
        assert!(!triggered(&usage, &usage.windows[2]));
        usage.windows.retain(|window| window.id == "week");
        assert!(picked(&usage).is_empty());
        assert!(!available(&usage));
        usage.windows[0].remaining_percent = Some(38.0);
        usage.billing = Some(UsageBilling::Api);
        assert!(picked(&usage).is_empty());
        assert!(available(&usage));
    }

    #[test]
    fn little_that_is_left_has_a_color_of_its_own() {
        for (percent, color, bar) in [
            (100.0, theme::TEXT_PRIMARY, theme::ACCENT),
            (21.0, theme::TEXT_PRIMARY, theme::ACCENT),
            (20.0, theme::WARNING, theme::WARNING),
            (6.0, theme::WARNING, theme::WARNING),
            (5.0, theme::ERROR, theme::ERROR),
            (0.0, theme::ERROR, theme::ERROR),
        ] {
            assert_eq!(tone(percent / 100.0), color, "{percent}");
            assert_eq!(filling(percent / 100.0), bar, "{percent}");
        }
    }

    #[test]
    fn a_long_name_takes_more_lines_and_stays_whole() {
        let ctx = egui::Context::default();
        let height = |name: &str| {
            let mut height = 0.0;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(272.0);
                let look = (FontId::proportional(12.5), theme::TEXT_SECONDARY);
                let before = ui.cursor().top();
                ui.spacing_mut().item_spacing.y = 0.0;
                show_named(ui, (name, look.clone()), ("100% remaining", look));
                height = ui.cursor().top() - before;
            });
            output.textures_delta.clear();
            height
        };
        assert_eq!(height("Weekly"), 20.0);
        assert!(height(&format!("{} \u{b7} Weekly", "model-".repeat(12))) > 40.0);
    }

    #[test]
    fn a_renewal_tells_how_long_it_takes_and_when_it_is() {
        let now = 1_798_600_000;
        let told = |left: u64| renewal(now + left, now, &TimeZone::UTC).unwrap();
        assert_eq!(told(0).0, "Reset is due");
        assert_eq!(told(20).0, "Resets in 1 min");
        assert_eq!(told(4 * 3600 + 600).0, "Resets in 4 h 10 min");
        assert_eq!(told(5 * 86_400).0, "Resets in 5 d");
        let (until, date) = told(5 * 86_400 + 3 * 3600);
        assert_eq!(until, "Resets in 5 d 3 h");
        assert_eq!(date, "Jan 4, 06:06");
        assert!(renewal(u64::MAX, now, &TimeZone::UTC).is_none());
    }
}
