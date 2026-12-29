//! The plan limit from `grok usage --json`, where the installed CLI and its
//! background service make it available.

use serde_json::Value;

use crate::acp::{quota_reset, string};
use crate::{ProviderUsage, UsageBilling, UsageWindow};

pub(super) fn read(value: &Value, model: Option<&str>) -> Option<ProviderUsage> {
    if value
        .get("partialFailure")
        .is_some_and(|failure| !failure.is_null())
    {
        return None;
    }
    let status = string(value, "status")?;
    // This whole-plan number is applicable to the Grok family. A custom or
    // third-party model may bill to another scope.
    if !model.is_some_and(|model| model.starts_with("grok-")) {
        return None;
    }
    let mut usage = ProviderUsage {
        provider: "Grok Build".into(),
        plan: None,
        windows: Vec::new(),
        balance: None,
        billing: None,
        fallback_enabled: None,
        triggered_windows: Vec::new(),
        stale: false,
    };
    match status {
        "apiKey" => usage.billing = Some(UsageBilling::Api),
        "ok" => {
            let (id, label, duration_minutes) = match string(value, "period") {
                Some("weekly") => ("weekly", "Weekly", Some(7 * 24 * 60)),
                Some("monthly") => ("monthly", "Monthly", None),
                _ => ("plan", "Plan limit", None),
            };
            let used = value["usedPercent"].as_f64().filter(|used| *used >= 0.0)?;
            usage.windows.push(UsageWindow {
                id: id.into(),
                label: label.into(),
                duration_minutes,
                resets_at: quota_reset(value, "resetsAt"),
                remaining_percent: Some((100.0 - used).max(0.0)),
            });
            usage.plan = string(value, "plan").and_then(plan_name).map(str::to_owned);
        }
        _ => return None,
    }
    Some(usage)
}

fn plan_name(value: &str) -> Option<&'static str> {
    match value.to_ascii_lowercase().as_str() {
        "free" => Some("Free"),
        "supergrok" => Some("SuperGrok"),
        "supergrok heavy" | "supergrok_heavy" => Some("SuperGrok Heavy"),
        "premium" | "x premium" => Some("X Premium"),
        "premium+" | "x premium+" => Some("X Premium+"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_supported_plan_snapshot_is_account_quota_without_a_paid_claim() {
        let value = json!({
            "status":"ok","period":"weekly","usedPercent":103.0,"plan":"SuperGrok",
            "resetsAt":"2026-12-26T03:09:02Z","payAsYouGo":true,"partialFailure":null,
            "apiKey":"do-not-include"
        });
        let usage = read(&value, Some("grok-4.7")).unwrap();
        assert_eq!(usage.plan.as_deref(), Some("SuperGrok"));
        assert_eq!(usage.windows[0].remaining_percent, Some(0.0));
        assert!(usage.windows[0].resets_at.is_some());
        assert!(usage.billing.is_none());
        assert!(!serde_json::to_string(&usage)
            .unwrap()
            .contains("do-not-include"));
        assert!(read(&value, Some("custom-model")).is_none());
    }

    #[test]
    fn confirmed_api_key_and_unavailable_are_distinct() {
        let model = Some("grok-4.7");
        let api = read(&json!({"status":"apiKey"}), model).unwrap();
        assert_eq!(api.billing, Some(UsageBilling::Api));
        assert!(api.balance.is_none());
        assert!(read(&json!({"status":"noBillingData"}), model).is_none());
        let usage = read(
            &json!({"status":"ok","period":null,"usedPercent":35}),
            model,
        )
        .unwrap();
        assert_eq!(usage.windows[0].label, "Plan limit");
        assert_eq!(usage.windows[0].remaining_percent, Some(65.0));
        assert!(read(
            &json!({"status":"ok","period":"monthly","usedPercent":35,"partialFailure":"timeout"}),
            model
        )
        .is_none());
    }
}
