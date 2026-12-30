//! Read-only account limits on the same App Server as the conversation.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::usage::is_host;
use crate::{ProviderUsage, UsageBalance, UsageBilling, UsageWindow};

use super::content::string;

#[derive(Default)]
pub(super) struct Usage {
    account: Option<Account>,
    /// Whether requests go to OpenAI's own address, once Codex told.
    stock: Option<bool>,
    buckets: BTreeMap<String, Bucket>,
}

#[derive(Clone, Copy)]
enum Account {
    ChatGpt,
    Api,
}

struct Bucket {
    model: Option<String>,
    plan: Option<String>,
    windows: Vec<UsageWindow>,
    balance: Option<UsageBalance>,
    spend: Option<UsageWindow>,
    name: Option<String>,
}

impl Usage {
    pub(super) fn account(&mut self, kind: Option<&str>) {
        self.buckets.clear();
        self.account = match kind {
            Some("chatgpt" | "chatgptAuthTokens") => Some(Account::ChatGpt),
            Some("apiKey" | "apikey") => Some(Account::Api),
            _ => None,
        };
    }

    /// An API key alone does not say who bills: a proxy may take the requests.
    pub(super) fn needs_address(&self) -> bool {
        matches!(self.account, Some(Account::Api)) && self.stock.is_none()
    }

    /// The effective configuration, as Codex tells it. It has no address
    /// unless the user set one.
    pub(super) fn address(&mut self, answer: &Value) {
        let config = &answer["config"];
        self.stock = Some(
            config.is_object()
                && match &config["openai_base_url"] {
                    Value::Null => true,
                    Value::String(address) => is_host(address, "api.openai.com"),
                    _ => false,
                },
        );
    }

    pub(super) fn clear(&mut self) {
        self.buckets.clear();
    }

    pub(super) fn has_account(&self) -> bool {
        self.account.is_some()
    }

    pub(super) fn has_limits(&self) -> bool {
        matches!(self.account, Some(Account::ChatGpt))
    }

    pub(super) fn read(&mut self, response: &Value) {
        self.buckets.clear();
        if let Some(buckets) = response["rateLimitsByLimitId"].as_object() {
            for (id, bucket) in buckets {
                self.set(id, bucket);
            }
        }
        if let Some(bucket) = response.get("rateLimits").filter(|value| value.is_object()) {
            let id = string(bucket, "limitId").unwrap_or("codex");
            if !self.buckets.contains_key(id) {
                self.set(id, bucket);
            }
        }
    }

    pub(super) fn update(&mut self, bucket: &Value) {
        if bucket.is_object() {
            self.set(string(bucket, "limitId").unwrap_or("codex"), bucket);
        }
    }

    fn set(&mut self, id: &str, value: &Value) {
        let Some(id) = label(id) else { return };
        let previous = self.buckets.remove(&id);
        let prior = previous.as_ref();
        // In an update, null only says that the value was not at hand.
        let told = |key| value.get(key).filter(|value| !value.is_null());
        let windows = ["primary", "secondary"]
            .into_iter()
            .filter_map(|slot| {
                if let Some(value) = value.get(slot) {
                    window(&id, slot, value)
                } else {
                    let slot = format!("{id}:{slot}");
                    prior?
                        .windows
                        .iter()
                        .find(|window| window.id == slot)
                        .cloned()
                }
            })
            .collect();
        let model = if told("normalModelSlug").is_some() {
            string(value, "normalModelSlug").and_then(label)
        } else {
            prior.and_then(|bucket| bucket.model.clone())
        };
        let plan = if told("planType").is_some() {
            string(value, "planType").and_then(plan_name)
        } else {
            prior.and_then(|bucket| bucket.plan.clone())
        };
        let balance = if let Some(credits) = told("credits") {
            string(credits, "balance")
                .filter(|amount| {
                    amount.len() <= 24
                        && amount
                            .bytes()
                            .all(|byte| byte.is_ascii_digit() || byte == b'.')
                        && amount.parse::<f64>().is_ok_and(|value| value.is_finite())
                })
                .map(|amount| UsageBalance {
                    amount: amount.to_owned(),
                    unit: "credits".to_owned(),
                    kind: UsageBilling::ExtraCredits,
                })
        } else {
            prior.and_then(|bucket| bucket.balance.clone())
        };
        let spend = if let Some(spend) = told("individualLimit") {
            spend_window(&id, spend)
        } else {
            prior.and_then(|bucket| bucket.spend.clone())
        };
        let name = if told("limitName").is_some() {
            string(value, "limitName")
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 80
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b" -_.".contains(&byte))
                })
                .map(str::to_owned)
        } else {
            prior.and_then(|bucket| bucket.name.clone())
        };
        self.buckets.insert(
            id,
            Bucket {
                model,
                plan,
                windows,
                balance,
                spend,
                name,
            },
        );
    }

    pub(super) fn snapshot(
        &self,
        provider: &str,
        model: Option<&str>,
        plan: Option<&str>,
        stale: bool,
    ) -> Option<ProviderUsage> {
        let mut usage = ProviderUsage {
            provider: "OpenAI".to_owned(),
            plan: plan.and_then(plan_name),
            windows: Vec::new(),
            balance: None,
            billing: None,
            fallback_enabled: None,
            triggered_windows: Vec::new(),
            stale,
        };
        if provider != "openai" {
            let bucket = self.buckets.get(provider)?;
            let spend = bucket.spend.as_ref()?.clone();
            usage.provider = bucket.name.clone().unwrap_or(label(provider)?);
            usage.plan = None;
            usage.windows.push(spend);
            return Some(usage);
        }
        match self.account? {
            Account::Api => {
                if self.stock != Some(true) {
                    return None;
                }
                usage.billing = Some(UsageBilling::Api);
                Some(usage)
            }
            Account::ChatGpt => {
                let base = self.buckets.get("codex");
                for (id, bucket) in &self.buckets {
                    if id != "codex" && (model.is_none() || model != bucket.model.as_deref()) {
                        continue;
                    }
                    usage.windows.extend(bucket.windows.iter().cloned());
                    usage.windows.extend(bucket.spend.iter().cloned());
                    if usage.plan.is_none() {
                        usage.plan.clone_from(&bucket.plan);
                    }
                    if usage.balance.is_none() {
                        usage.balance.clone_from(&bucket.balance);
                    }
                }
                if let Some(base) = base {
                    usage.balance = base.balance.clone().or(usage.balance);
                }
                // This contract reports available credits, not whether this turn
                // was charged to them. Do not infer a switch from empty quota.
                (usage
                    .windows
                    .iter()
                    .any(|window| window.remaining_percent.is_some())
                    || usage.balance.is_some())
                .then_some(usage)
            }
        }
    }
}

fn spend_window(id: &str, value: &Value) -> Option<UsageWindow> {
    // A configured USD cap and an actual reported spend distinguish the
    // budget from an uncapped gateway's default percentage.
    let money = |field| {
        string(value, field)
            .and_then(|amount| amount.parse::<f64>().ok())
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
    };
    money("limit")?;
    money("used")?;
    Some(UsageWindow {
        id: format!("{id}:spend"),
        label: "Spend limit".to_owned(),
        duration_minutes: None,
        resets_at: value["resetsAt"].as_u64().filter(|value| *value > 0),
        remaining_percent: Some(value["remainingPercent"].as_f64()?.clamp(0.0, 100.0)),
    })
}

fn window(id: &str, slot: &str, value: &Value) -> Option<UsageWindow> {
    let remaining_percent = value["usedPercent"]
        .as_i64()
        .map(|used| (100 - used.clamp(0, 100)) as f64);
    let resets_at = value["resetsAt"].as_u64().filter(|value| *value > 0);
    if remaining_percent.is_none() && resets_at.is_none() {
        return None;
    }
    let duration = value["windowDurationMins"]
        .as_u64()
        .filter(|value| *value > 0);
    let label = match duration {
        Some(300) => "5 hours".to_owned(),
        Some(10_080) => "Weekly".to_owned(),
        Some(minutes) if minutes % 1_440 == 0 => format!("{} days", minutes / 1_440),
        Some(minutes) if minutes % 60 == 0 => format!("{} hours", minutes / 60),
        Some(minutes) => format!("{minutes} minutes"),
        None if slot == "primary" => "Primary limit".to_owned(),
        None => "Secondary limit".to_owned(),
    };
    Some(UsageWindow {
        id: format!("{id}:{slot}"),
        label: if id == "codex" {
            label
        } else {
            format!("{id} · {label}")
        },
        duration_minutes: duration,
        resets_at,
        remaining_percent,
    })
}

fn label(word: &str) -> Option<String> {
    (!word.is_empty()
        && word.len() <= 80
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)))
    .then(|| word.to_owned())
}

fn plan_name(plan: &str) -> Option<String> {
    let plan = label(plan)?;
    if plan == "unknown" {
        return None;
    }
    let mut letters = plan.chars();
    let first = letters.next()?.to_ascii_uppercase();
    Some(format!(
        "ChatGPT {first}{}",
        letters.as_str().replace('_', " ")
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn codex_only_includes_the_base_and_matching_model_quota() {
        let mut source = Usage::default();
        source.account(Some("chatgpt"));
        source.read(&json!({
            "accountId": "private-account",
            "rateLimitsByLimitId": {
                "codex": {
                    "primary": {"windowDurationMins": 300, "usedPercent": 100},
                    "secondary": {"windowDurationMins": 10080, "usedPercent": 58, "resetsAt": 1720000000},
                    "credits": {"balance": "12.50", "hasCredits": true}
                },
                "extra": {
                    "normalModelSlug": "example",
                    "primary": {"windowDurationMins": 1440, "usedPercent": 10}
                }
            }
        }));
        let usage = source
            .snapshot("openai", Some("example"), Some("plus"), false)
            .unwrap();
        assert_eq!(usage.plan.as_deref(), Some("ChatGPT Plus"));
        assert_eq!(usage.windows.len(), 3);
        assert_eq!(usage.windows[0].remaining_percent, Some(0.0));
        assert_eq!(usage.windows[1].remaining_percent, Some(42.0));
        assert_eq!(usage.billing, None);
        assert!(usage.triggered_windows.is_empty());
        let json = serde_json::to_string(&usage).unwrap();
        assert!(!json.contains("private-account"));
        assert_eq!(
            source
                .snapshot("openai", Some("other"), None, false)
                .unwrap()
                .windows
                .len(),
            2
        );
        source.account(Some("apikey"));
        source.address(&json!({"config": {"model": "example"}}));
        let usage = source
            .snapshot("openai", Some("example"), None, false)
            .unwrap();
        assert_eq!(usage.billing, Some(UsageBilling::Api));
        assert!(usage.windows.is_empty());
        assert!(usage.balance.is_none());
    }

    #[test]
    fn an_api_key_is_paid_openai_use_only_at_the_address_of_openai() {
        let billing = |answer: Option<Value>| {
            let mut source = Usage::default();
            source.account(Some("apiKey"));
            assert!(source.needs_address());
            if let Some(answer) = answer {
                source.address(&answer);
                assert!(!source.needs_address());
            }
            let usage = source.snapshot("openai", Some("example"), None, false);
            usage.and_then(|usage| usage.billing)
        };
        for stock in [
            json!({"config": {}}),
            json!({"config": {"openai_base_url": null}}),
            json!({"config": {"openai_base_url": "https://api.openai.com/v1"}}),
        ] {
            assert_eq!(billing(Some(stock)), Some(UsageBilling::Api));
        }
        for other in [
            None,
            Some(Value::Null),
            Some(json!({"config": {"openai_base_url": "https://proxy.invalid/v1"}})),
        ] {
            assert_eq!(billing(other), None);
        }
    }

    #[test]
    fn null_in_an_update_keeps_what_was_known() {
        let mut source = Usage::default();
        source.account(Some("chatgpt"));
        source.read(&json!({"rateLimitsByLimitId": {
            "codex": {
                "planType": "plus",
                "primary": {"windowDurationMins": 300, "usedPercent": 10},
                "credits": {"balance": "12.50"},
                "individualLimit": {"limit": "25", "used": "10", "remainingPercent": 60}
            },
            "extra": {
                "limitName": "Extra", "normalModelSlug": "example",
                "primary": {"windowDurationMins": 300, "usedPercent": 20}
            }
        }}));
        for (id, used) in [("codex", 30), ("extra", 40)] {
            source.update(&json!({
                "limitId": id, "limitName": null, "normalModelSlug": null, "planType": null,
                "primary": {"windowDurationMins": 300, "usedPercent": used},
                "credits": null, "individualLimit": null
            }));
        }
        let usage = source
            .snapshot("openai", Some("example"), None, false)
            .unwrap();
        assert_eq!(usage.plan.as_deref(), Some("ChatGPT Plus"));
        assert_eq!(usage.balance.unwrap().amount, "12.50");
        let left: Vec<_> = usage
            .windows
            .iter()
            .map(|window| (window.id.as_str(), window.remaining_percent.unwrap()))
            .collect();
        assert_eq!(
            left,
            [
                ("codex:primary", 70.0),
                ("codex:spend", 60.0),
                ("extra:primary", 60.0)
            ]
        );
        assert_eq!(source.buckets["extra"].name.as_deref(), Some("Extra"));
    }

    #[test]
    fn notification_replaces_only_its_bucket() {
        let mut source = Usage::default();
        source.account(Some("chatgpt"));
        source.read(&json!({
            "rateLimits": {
                "primary": {"windowDurationMins": 300, "usedPercent": 10}
            }
        }));
        source.update(&json!({
            "limitId": "extra",
            "normalModelSlug": "example",
            "primary": {"windowDurationMins": 10080, "usedPercent": 40}
        }));
        let usage = source
            .snapshot("openai", Some("example"), None, false)
            .unwrap();
        assert_eq!(usage.windows.len(), 2);
        assert_eq!(usage.windows[0].remaining_percent, Some(90.0));
        assert_eq!(usage.windows[1].remaining_percent, Some(60.0));

        source.update(&json!({
            "limitId": "extra",
            "primary": {"windowDurationMins": 10080, "usedPercent": 50}
        }));
        let usage = source
            .snapshot("openai", Some("example"), None, false)
            .unwrap();
        assert_eq!(usage.windows[1].remaining_percent, Some(50.0));
        source.update(&json!({
            "limitId": "extra",
            "primary": {"windowDurationMins": 10080, "resetsAt": 1_900_000_000}
        }));
        let usage = source
            .snapshot("openai", Some("example"), None, false)
            .unwrap();
        assert_eq!(usage.windows[1].remaining_percent, None);
        assert_eq!(usage.windows[1].resets_at, Some(1_900_000_000));
        source.update(&json!({"limitId": "extra", "primary": null}));
        let usage = source
            .snapshot("openai", Some("example"), None, false)
            .unwrap();
        assert_eq!(usage.windows.len(), 1);
    }
}
