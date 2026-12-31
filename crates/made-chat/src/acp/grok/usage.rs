//! Grok Build plan usage from ACP and the CLI's structured usage command.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::acp::{quota_reset, string};
use crate::{ProviderUsage, UsageBalance, UsageBilling, UsageWindow};

const CONFIG_LIMIT: u64 = 1024 * 1024;

/// Account billing cannot identify a custom model or an override of a stock ID.
/// Inspect reports the loaded configuration layers without reimplementing Grok's discovery.
pub(super) fn stock_route(command: &Command, report: &Value) -> bool {
    let has_override = [
        "GROK_CONFIG",
        "GROK_CONFIG_PATH",
        "GROK_AUTH_PROVIDER_COMMAND",
        "GROK_DEPLOYMENT_KEY",
        "GROK_MANAGED_CONFIG_URL",
        "GROK_CLI_CHAT_PROXY_BASE_URL",
        "GROK_MODELS_BASE_URL",
        "GROK_MODELS_LIST_URL",
        "GROK_XAI_API_BASE_URL",
        "GROK_OIDC_ISSUER",
        "GROK_OAUTH2_ISSUER",
    ]
    .iter()
    .any(|name| {
        command.get_envs().find(|(key, _)| key == name).map_or_else(
            || std::env::var_os(name).is_some_and(|value| !value.is_empty()),
            |(_, value)| value.is_some_and(|value| !value.is_empty()),
        )
    });
    !has_override
        && report["configSources"]["layers"]
            .as_array()
            .is_some_and(|layers| {
                layers.iter().all(|layer| {
                    string(layer, "path")
                        .and_then(read_config)
                        .is_some_and(|config| standard_config(&config))
                })
            })
}

pub(super) fn read_config(path: &str) -> Option<toml::Table> {
    let path = Path::new(path);
    if !path.is_absolute() || !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut contents = String::new();
    File::open(path)
        .ok()?
        .take(CONFIG_LIMIT + 1)
        .read_to_string(&mut contents)
        .ok()?;
    if contents.len() as u64 > CONFIG_LIMIT {
        return None;
    }
    toml::from_str(&contents).ok()
}

fn standard_config(config: &toml::Table) -> bool {
    // Version overlays can add routing fields after the top-level layer is read.
    if ["model", "model_providers", "version_overrides"]
        .iter()
        .any(|key| config.contains_key(*key))
    {
        return false;
    }
    [
        (
            "endpoints",
            &[
                "cli_chat_proxy_base_url",
                "backend_url",
                "deployment_key",
                "managed_config_url",
                "xai_api_base_url",
                "models_base_url",
                "models_list_url",
                "models_endpoint",
            ][..],
        ),
        ("auth", &["auth_provider_command", "oauth2", "oidc"]),
        (
            "grok_com_config",
            &["auth_provider_command", "oauth2", "oidc"],
        ),
        ("models", &["extra_headers"]),
    ]
    .iter()
    .all(|(table, keys)| {
        config.get(*table).is_none_or(|value| {
            value
                .as_table()
                .is_some_and(|entries| keys.iter().all(|key| !entries.contains_key(*key)))
        })
    })
}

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
    let mut usage = snapshot(string(value, "plan"));
    match status {
        "apiKey" => usage.billing = Some(UsageBilling::Api),
        "ok" => {
            let remaining = remaining(value["usedPercent"].as_f64())?;
            usage.windows.push(window(
                string(value, "period"),
                quota_reset(value, "resetsAt"),
                Some(remaining),
            ));
            usage.fallback_enabled = match string(&value["payAsYouGo"], "mode") {
                Some("limited" | "unlimited" | "noPersonalLimit") => Some(true),
                Some("disabled") => Some(false),
                _ => None,
            };
        }
        _ => return None,
    }
    Some(usage)
}

pub(super) fn read_billing(value: &Value) -> Option<ProviderUsage> {
    let config = value.get("config").unwrap_or(value);
    let tier = string(value, "subscription_tier").or_else(|| string(config, "subscriptionTier"));
    let mut usage = snapshot(tier);
    let period = &config["currentPeriod"];
    let period_type = string(period, "type");
    let reset = quota_reset(period, "end").or_else(|| quota_reset(config, "billingPeriodEnd"));
    if let Some(percent) = remaining(config["creditUsagePercent"].as_f64()) {
        usage
            .windows
            .push(window(period_type, reset, Some(percent)));
    } else if let Some((used, limit)) =
        cents(&config["used"]).zip(cents(&config["monthlyLimit"]).filter(|limit| *limit > 0))
    {
        usage.windows.push(window(
            Some("monthly"),
            quota_reset(config, "billingPeriodEnd")
                .or_else(|| reset.filter(|_| period_type == Some("USAGE_PERIOD_TYPE_MONTHLY"))),
            remaining(Some(100.0 * used as f64 / limit as f64)),
        ));
    } else if reset.is_some() {
        usage.windows.push(window(period_type, reset, None));
    }
    // This is the account's prepaid balance in USD cents. Spend accumulated
    // across the account cannot establish what is funding the current turn.
    usage.balance = cents(&config["prepaidBalance"]).map(|cents| UsageBalance {
        amount: format!("{}.{:02}", cents / 100, cents % 100),
        unit: "USD".into(),
        kind: UsageBilling::ExtraCredits,
    });
    (usage.balance.is_some()
        || usage
            .windows
            .iter()
            .any(|window| window.remaining_percent.is_some()))
    .then_some(usage)
}

fn snapshot(plan: Option<&str>) -> ProviderUsage {
    ProviderUsage {
        provider: "Grok Build".into(),
        plan: plan.and_then(plan_name).map(str::to_owned),
        windows: Vec::new(),
        balance: None,
        billing: None,
        fallback_enabled: None,
        triggered_windows: Vec::new(),
        stale: false,
    }
}

fn window(
    period: Option<&str>,
    resets_at: Option<u64>,
    remaining_percent: Option<f64>,
) -> UsageWindow {
    let (id, label, duration_minutes) = match period {
        Some("weekly" | "USAGE_PERIOD_TYPE_WEEKLY") => ("weekly", "Weekly", Some(7 * 24 * 60)),
        Some("monthly" | "USAGE_PERIOD_TYPE_MONTHLY") => ("monthly", "Monthly", None),
        _ => ("plan", "Plan limit", None),
    };
    UsageWindow {
        id: id.into(),
        label: label.into(),
        duration_minutes,
        resets_at,
        remaining_percent,
    }
}

fn remaining(used: Option<f64>) -> Option<f64> {
    used.filter(|used| *used >= 0.0)
        .map(|used| (100.0 - used).max(0.0))
}

fn cents(value: &Value) -> Option<u64> {
    let object = value.as_object()?;
    // The provider omits the scalar inside a zero-valued money object.
    match object.get("val") {
        Some(value) => value.as_u64().or_else(|| value.as_str()?.parse().ok()),
        None if object.is_empty() => Some(0),
        None => None,
    }
}

fn plan_name(value: &str) -> Option<&'static str> {
    let normalized = value.trim().to_ascii_lowercase();
    match normalized
        .strip_prefix("subscription_tier_")
        .unwrap_or(&normalized)
    {
        "free" => Some("Free"),
        "pro" => Some("Pro"),
        "supergrok" => Some("SuperGrok"),
        "supergrok plus" | "supergrok_plus" => Some("SuperGrok Plus"),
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

    #[test]
    fn monthly_usage_can_come_from_a_typed_period_or_a_legacy_budget() {
        let typed = read_billing(&json!({
            "config": {
                "creditUsagePercent": 20,
                "currentPeriod": {"type": "USAGE_PERIOD_TYPE_MONTHLY", "end": "2027-01-01T00:00:00Z"},
                "monthlyLimit": {"val": 2000},
                "used": {"val": 1500}
            }
        })).unwrap();
        let legacy = read_billing(&json!({
            "monthlyLimit": {"val": "2000"},
            "used": {"val": 1500},
            "billingPeriodEnd": "2027-01-01T00:00:00Z"
        }))
        .unwrap();
        assert_eq!(typed.windows[0].remaining_percent, Some(80.0));
        assert_eq!(legacy.windows[0].remaining_percent, Some(25.0));
        assert!(typed
            .windows
            .iter()
            .chain(&legacy.windows)
            .all(|window| window.id == "monthly" && window.resets_at.is_some()));
    }

    #[test]
    fn omitted_percentage_stays_unknown_and_a_reported_zero_balance_is_kept() {
        let value = json!({
            "currentPeriod": {"type":"USAGE_PERIOD_TYPE_WEEKLY", "end":"2027-01-01T00:00:00Z"},
            "prepaidBalance": {}
        });
        let usage = read_billing(&value).unwrap();
        assert_eq!(usage.windows[0].remaining_percent, None);
        assert_eq!(usage.balance.unwrap().amount, "0.00");
        let mut value = value;
        value["prepaidBalance"] = Value::Null;
        assert!(read_billing(&value).is_none());
    }

    #[test]
    fn a_stock_id_override_is_not_proof_of_stock_billing() {
        let config = |source| toml::from_str::<toml::Table>(source).unwrap();
        assert!(standard_config(&config("[models]\ndefault = 'grok-4.7'")));
        assert!(!standard_config(&config(
            "[model.'grok-4.7']\nbase_url = 'https://example.invalid/v1'"
        )));
        assert!(!standard_config(&config(
            "[endpoints]\nmodels_base_url = 'https://example.invalid/v1'"
        )));
        assert!(!standard_config(&config(
            "[auth.oidc]\nissuer = 'https://example.invalid'"
        )));
        assert!(!standard_config(&config(
            "[[version_overrides]]\nminimum_version = '1.0.0'\n[version_overrides.model.'grok-4.7']\nbase_url = 'https://example.invalid/v1'"
        )));
    }

    #[test]
    fn route_check_uses_the_files_reported_by_inspect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("config.toml");
        let report = json!({"configSources": {"layers": [{"role":"user", "path":path}]}});
        let command = Command::new("grok");
        std::fs::write(
            &path,
            "[model.'grok-4.7']\nbase_url = 'https://example.invalid/v1'",
        )
        .unwrap();
        assert!(!stock_route(&command, &report));
        assert!(!stock_route(&command, &json!({"configSources": {}})));
    }
}
