//! Provider quota and billing beside the composer context meter.

use std::time::SystemTime;

use eframe::egui::{self, Align2, CornerRadius, Id, Margin, Rect, Stroke, StrokeKind, Ui};
use jiff::tz::TimeZone;
use made_chat::{ProviderUsage, UsageBilling, UsageWindow};

use super::item::{row_button, Cx};
use super::{kit, request};
use crate::{recent_sessions, theme};

pub(super) const TARGET: f32 = 28.0;
pub(super) const HEIGHT: f32 = 13.0;
pub(super) const WEIGHT: f32 = 2.0;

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

fn meters(usage: &ProviderUsage) -> [Option<&UsageWindow>; 2] {
    if matches!(
        usage.billing,
        Some(UsageBilling::Api | UsageBilling::MeteredApi)
    ) {
        return [None, None];
    }
    let known = usage
        .windows
        .iter()
        .filter(|window| share(window).is_some());
    let by_duration = |minutes| {
        known
            .clone()
            .find(|window| window.duration_minutes == Some(minutes))
    };
    if let (Some(short), Some(week)) = (by_duration(300), by_duration(7 * 24 * 60)) {
        return [Some(short), Some(week)];
    }
    let mut ordered: Vec<_> = known.collect();
    ordered.sort_by_key(|window| (window.duration_minutes.is_none(), window.duration_minutes));
    let mut ordered = ordered.into_iter();
    [ordered.next(), ordered.next()]
}

fn triggered(usage: &ProviderUsage, window: &UsageWindow) -> bool {
    charged(usage.billing) && usage.triggered_windows.contains(&window.id)
}

fn glyph(ui: &Ui, center: egui::Pos2, usage: &ProviderUsage) {
    let [first, second] = meters(usage);
    let Some(first) = first else {
        let color = if charged(usage.billing) {
            theme::INFO
        } else {
            theme::TEXT_TERTIARY
        };
        ui.painter()
            .text(center, Align2::CENTER_CENTER, "$", kit::bold(15.0), color);
        return;
    };
    let positions = if second.is_some() {
        [-3.0, 3.0]
    } else {
        [0.0; 2]
    };
    for (window, offset) in [Some(first), second].into_iter().zip(positions) {
        let Some(window) = window else { continue };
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
                    .line_segment([fill, bottom], Stroke::new(WEIGHT, theme::ACCENT));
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
    cx: &mut Cx<'_>,
) {
    let rect = Rect::from_center_size(rect.center(), egui::Vec2::splat(TARGET));
    let (response, pressed) = row_button(ui, rect, id, "Provider usage", cx);
    let id = id.with("menu");
    let open = egui::Popup::is_id_open(ui.ctx(), id);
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
    let margin = 12;
    let frame_width = 2.0 * f32::from(margin);
    let width = 280.0_f32.min((screen.width() - frame_width).max(1.0));
    let left = (rect.right() - width - frame_width).max(screen.left());
    let anchor = rect.with_min_x(left);
    let height = (rect.top() - screen.top() - frame_width - 8.0).max(32.0);
    let away = cx.away.is_some();
    let shown = egui::Popup::menu(&response)
        .id(id)
        .open_memory(pressed.then_some(egui::SetOpenCommand::Toggle))
        .anchor(anchor)
        .align(egui::RectAlign::TOP_START)
        .gap(8.0)
        .frame(kit::menu_frame().inner_margin(Margin::same(margin)))
        .show(|ui| {
            ui.set_width(width);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| details(ui, usage, away));
        });
    if shown.is_none() {
        if focus && !response.hovered() {
            response.show_tooltip_text("Provider usage");
        }
        response.on_hover_text("Provider usage");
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

fn details(ui: &mut Ui, usage: &ProviderUsage, away: bool) {
    let title = usage.plan.as_ref().map_or_else(
        || usage.provider.clone(),
        |plan| format!("{} · {plan}", usage.provider),
    );
    let title = egui::RichText::new(title).font(kit::bold(13.5));
    ui.add(egui::Label::new(title).wrap());

    let now = SystemTime::UNIX_EPOCH
        .elapsed()
        .unwrap_or_default()
        .as_secs();
    let expired = usage
        .windows
        .iter()
        .any(|window| window.resets_at.is_some_and(|reset| reset <= now));
    if usage.stale || away || expired {
        request::note(
            ui,
            "Last reported usage · may be out of date",
            theme::WARNING,
        );
    }

    let zone = TimeZone::system();
    for window in &usage.windows {
        ui.add_space(4.0);
        let title = share(window).map_or_else(
            || window.label.clone(),
            |share| format!("{} · {:.0}% remaining", window.label, 100.0 * share),
        );
        request::note(ui, &title, theme::TEXT_PRIMARY);
        if let Some(reset) = window
            .resets_at
            .and_then(|seconds| i64::try_from(seconds).ok())
            .and_then(|seconds| seconds.checked_mul(1000))
        {
            let date = recent_sessions::full_time(reset, &zone);
            if !date.is_empty() {
                request::note(ui, &format!("Resets {date}"), theme::TEXT_SECONDARY);
            }
        }
        if triggered(usage, window) {
            request::note(ui, "This limit triggered credit use", theme::INFO);
        }
    }

    if let Some(billing) = usage.billing {
        ui.add_space(4.0);
        let source = format!("{} · In use", billing_name(billing));
        let color = if charged(Some(billing)) {
            theme::INFO
        } else {
            theme::TEXT_PRIMARY
        };
        request::note(ui, &source, color);
    }
    if let Some(balance) = &usage.balance {
        let mark = if usage.billing == Some(balance.kind) {
            "Balance"
        } else {
            "Available"
        };
        let name = billing_name(balance.kind);
        let amount = &balance.amount;
        let unit = &balance.unit;
        request::note(
            ui,
            &format!("{name} · {mark}: {amount} {unit}"),
            theme::TEXT_SECONDARY,
        );
    } else if charged(usage.billing) && usage.billing != Some(UsageBilling::MeteredApi) {
        request::note(ui, "Balance unavailable", theme::TEXT_SECONDARY);
    }
    if let Some(enabled) = usage.fallback_enabled {
        let status = if enabled { "on" } else { "off" };
        request::note(
            ui,
            &format!("Use credits when quota is exhausted: {status}"),
            theme::TEXT_SECONDARY,
        );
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
    fn picks_known_five_hour_and_weekly_windows_before_other_windows() {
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
            meters(usage).map(|meter| meter.map(|window| window.id.clone()))
        };
        assert_eq!(picked(&usage), [Some("short".into()), Some("week".into())]);
        assert!(triggered(&usage, &usage.windows[2]));
        assert!(!triggered(&usage, &usage.windows[1]));

        usage.windows[1].remaining_percent = None;
        assert_eq!(picked(&usage), [Some("short".into()), Some("daily".into())]);

        usage.billing = None;
        assert!(!triggered(&usage, &usage.windows[2]));
        usage.windows.retain(|window| window.id == "week");
        assert_eq!(picked(&usage), [None, None]);
        assert!(!available(&usage));
        usage.windows[0].remaining_percent = Some(38.0);
        usage.billing = Some(UsageBilling::Api);
        assert_eq!(picked(&usage), [None, None]);
        assert!(available(&usage));
    }
}
