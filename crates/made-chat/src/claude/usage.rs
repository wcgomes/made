//! Account limits from the running Claude Code stream, with no credential access.

use serde_json::Value;

use super::tools::string;
use crate::{ProviderUsage, UsageBilling, UsageWindow};

const WINDOWS: [(&str, &str, u64); 4] = [
    ("five_hour", "5 hours", 300),
    ("seven_day", "Weekly", 10_080),
    ("seven_day_opus", "Weekly · Opus", 10_080),
    ("seven_day_sonnet", "Weekly · Sonnet", 10_080),
];

#[derive(Default)]
pub(super) struct Usage {
    reading: Option<ProviderUsage>,
    model: Option<String>,
    pub(super) revision: u64,
    pub(super) subscription: bool,
}

impl Usage {
    pub(super) fn account(&mut self, account: &Value) {
        self.revision = self.revision.wrapping_add(1);
        let source = string(account, "apiKeySource");
        let login = string(account, "tokenSource");
        let (provider, api) = match string(account, "apiProvider") {
            Some("bedrock") => ("Amazon Bedrock", true),
            Some("vertex") => ("Google Vertex AI", true),
            Some("foundry") => ("Microsoft Foundry", true),
            Some("firstParty") | None => (
                "Anthropic",
                matches!(source, Some("ANTHROPIC_API_KEY"))
                    || string(account, "subscriptionType") == Some("Claude API"),
            ),
            Some(_) => {
                self.subscription = false;
                self.reading = None;
                self.model = None;
                return;
            }
        };
        let plan = plan(string(account, "subscriptionType"));
        self.subscription = !api
            && (plan.is_some()
                || matches!(login, Some("claudeai" | "claudeAi" | "claude.ai"))
                || string(account, "subscriptionType") == Some("Claude subscription"));
        self.reading = (self.subscription || api).then(|| ProviderUsage {
            provider: provider.into(),
            plan: if api { None } else { plan.map(str::to_owned) },
            windows: Vec::new(),
            balance: None,
            billing: api.then_some(UsageBilling::Api),
            fallback_enabled: None,
            triggered_windows: Vec::new(),
            stale: false,
        });
    }

    pub(super) fn snapshot(&self) -> Option<ProviderUsage> {
        self.reading
            .as_ref()
            .filter(|reading| {
                matches!(
                    reading.billing,
                    Some(UsageBilling::Api | UsageBilling::ExtraCredits)
                ) || reading
                    .windows
                    .iter()
                    .any(|window| window.remaining_percent.is_some())
            })
            .cloned()
    }

    pub(super) fn model(&mut self, model: Option<&str>) -> bool {
        if model == self.model.as_deref() {
            return false;
        }
        self.model = model.map(str::to_owned);
        if !self.subscription {
            return false;
        }
        self.revision = self.revision.wrapping_add(1);
        if let Some(reading) = &mut self.reading {
            reading
                .windows
                .retain(|window| matches!(window.id.as_str(), "five_hour" | "seven_day"));
            reading.triggered_windows.clear();
            reading.billing = None;
        }
        true
    }

    pub(super) fn report(&mut self, revision: u64, report: &Value) {
        if revision != self.revision || !self.subscription {
            return;
        }
        let Some(reading) = &mut self.reading else {
            return;
        };
        if let Some(name) = plan(string(report, "subscription_type")) {
            reading.plan = Some(name.into());
        }
        if report["rate_limits_available"] == false {
            // This report describes quota availability. The active charging
            // mode is reported independently by a rate-limit event.
            reading.windows.clear();
            reading.triggered_windows.clear();
            reading.fallback_enabled = None;
            return;
        }
        let limits = &report["rate_limits"];
        if !limits.is_object() {
            reading.stale = true;
            return;
        }
        if let Some(enabled) = limits["extra_usage"]["is_enabled"].as_bool() {
            reading.fallback_enabled = Some(enabled);
        }
        let mut windows = Vec::new();
        for (id, label, duration) in WINDOWS
            .into_iter()
            .filter(|(id, _, _)| applicable(id, self.model.as_deref()))
        {
            let item = &limits[id];
            if item.is_object() {
                if let Some(window) = window(
                    id,
                    label,
                    duration,
                    reported_percent(item, "utilization_precise", "utilization"),
                    &item["resets_at"],
                ) {
                    windows.push(window);
                }
            }
        }
        if let Some(rows) = limits["limits"].as_array() {
            for row in rows {
                let id = match string(row, "kind") {
                    Some("session") if row["scope"].is_null() => "five_hour",
                    Some("weekly_all") if row["scope"].is_null() => "seven_day",
                    Some("weekly_scoped") => match string(&row["scope"]["model"], "display_name") {
                        Some("Opus" | "Claude Opus") => "seven_day_opus",
                        Some("Sonnet" | "Claude Sonnet") => "seven_day_sonnet",
                        _ => continue,
                    },
                    _ => continue,
                };
                if !applicable(id, self.model.as_deref()) {
                    continue;
                }
                if let Some((_, label, duration)) = WINDOWS.iter().find(|(name, _, _)| *name == id)
                {
                    if let Some(window) = window(
                        id,
                        label,
                        *duration,
                        reported_percent(row, "percent_precise", "percent"),
                        &row["resets_at"],
                    ) {
                        put(&mut windows, window);
                    }
                }
            }
        }
        let has_windows = limits["limits"].is_array()
            || WINDOWS.iter().any(|(id, _, _)| limits.get(id).is_some());
        if has_windows {
            reading.windows = windows;
        }
        reading.stale = !has_windows;
    }

    pub(super) fn limit_event(&mut self, info: &Value) -> bool {
        if !self.subscription || !info.is_object() {
            return false;
        }
        let Some(reading) = &mut self.reading else {
            return false;
        };
        let kind = string(info, "rateLimitType");
        let rejected = string(info, "status") == Some("rejected");
        if let Some(active) = info["isUsingOverage"].as_bool() {
            reading.billing = Some(if active {
                UsageBilling::ExtraCredits
            } else {
                UsageBilling::Subscription
            });
            reading.triggered_windows.clear();
            if active && rejected {
                if let Some(id) = kind.filter(|id| applicable(id, self.model.as_deref())) {
                    reading.triggered_windows.push(id.into());
                }
            }
        }
        for (id, label, duration) in WINDOWS
            .into_iter()
            .filter(|(id, _, _)| applicable(id, self.model.as_deref()))
        {
            let source = &info["unifiedWindows"][id];
            let percent = |value: &Value| value["utilization"].as_f64().map(|value| value * 100.0);
            let next = if kind == Some(id) {
                let used = if rejected {
                    Some(100.0)
                } else {
                    percent(info).or_else(|| percent(source))
                };
                let reset = info
                    .get("resetsAt")
                    .filter(|reset| !reset.is_null())
                    .unwrap_or(&source["resetsAt"]);
                window(id, label, duration, used, reset)
            } else if source.is_object() {
                window(id, label, duration, percent(source), &source["resetsAt"])
            } else {
                None
            };
            if let Some(next) = next {
                put(&mut reading.windows, next);
            }
        }
        self.revision = self.revision.wrapping_add(1);
        reading.stale = false;
        true
    }
}

fn plan(value: Option<&str>) -> Option<&'static str> {
    match value?.to_ascii_lowercase().as_str() {
        "pro" => Some("Pro"),
        "max" => Some("Max"),
        "team" => Some("Team"),
        "enterprise" => Some("Enterprise"),
        "ultra" => Some("Ultra"),
        _ => None,
    }
}

fn applicable(id: &str, model: Option<&str>) -> bool {
    match id {
        "five_hour" | "seven_day" => true,
        "seven_day_opus" => model.is_some_and(|model| model.split('-').any(|part| part == "opus")),
        "seven_day_sonnet" => {
            model.is_some_and(|model| model.split('-').any(|part| part == "sonnet"))
        }
        _ => false,
    }
}

fn reported_percent(value: &Value, precise: &str, rounded: &str) -> Option<f64> {
    [precise, rounded]
        .into_iter()
        .filter_map(|key| value[key].as_f64())
        .find(|percent| percent.is_finite() && *percent >= 0.0)
}

fn window(
    id: &str,
    label: &str,
    minutes: u64,
    percent_used: Option<f64>,
    reset: &Value,
) -> Option<UsageWindow> {
    let remaining_percent = percent_used
        .filter(|percent| percent.is_finite() && *percent >= 0.0)
        .map(|percent| (100.0 - percent).max(0.0));
    let resets_at = reset.as_u64().or_else(|| {
        let time: jiff::Timestamp = reset.as_str()?.parse().ok()?;
        u64::try_from(time.as_second()).ok()
    });
    (remaining_percent.is_some() || resets_at.is_some()).then(|| UsageWindow {
        id: id.into(),
        label: label.into(),
        duration_minutes: Some(minutes),
        resets_at,
        remaining_percent,
    })
}

fn put(windows: &mut Vec<UsageWindow>, mut next: UsageWindow) {
    if let Some(previous) = windows.iter_mut().find(|window| window.id == next.id) {
        let same_period = next.resets_at.is_none() || next.resets_at == previous.resets_at;
        next.resets_at = next.resets_at.or(previous.resets_at);
        if same_period {
            next.remaining_percent = next.remaining_percent.or(previous.remaining_percent);
        }
        *previous = next;
    } else {
        windows.push(next);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn no_quota_windows_does_not_erase_confirmed_paid_usage() {
        let mut usage = Usage::default();
        usage.account(&json!({"apiProvider": "firstParty", "subscriptionType": "max"}));
        usage.limit_event(&json!({
            "rateLimitType": "five_hour",
            "status": "rejected",
            "isUsingOverage": true
        }));
        usage.report(usage.revision, &json!({"rate_limits_available": false}));

        let reading = usage.snapshot().expect("confirmed paid usage");
        assert_eq!(reading.billing, Some(UsageBilling::ExtraCredits));
        assert!(reading.windows.is_empty());
        assert!(reading.triggered_windows.is_empty());
    }

    #[test]
    fn unknown_provider_clears_previous_account_and_rejects_old_reads() {
        let mut usage = Usage::default();
        usage.account(&json!({"apiProvider": "firstParty", "subscriptionType": "max"}));
        let old_revision = usage.revision;
        let limits = json!({"rate_limits": {"five_hour": {"utilization": 25}}});
        usage.report(old_revision, &limits);
        assert!(usage.snapshot().is_some());

        usage.account(&json!({"apiProvider": "unknown-vendor"}));
        assert!(!usage.subscription);
        assert_ne!(usage.revision, old_revision);
        usage.report(old_revision, &limits);
        assert!(usage.snapshot().is_none());
    }
}
