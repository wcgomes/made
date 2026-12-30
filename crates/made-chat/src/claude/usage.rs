//! Account limits from the running Claude Code stream, with no credential access.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::tools::string;
use crate::usage::is_host;
use crate::{ProviderUsage, UsageBilling, UsageWindow};

const WINDOWS: [(&str, &str, u64); 4] = [
    ("five_hour", "5 hours", 300),
    ("seven_day", "Weekly", 10_080),
    ("seven_day_opus", "Weekly · Opus", 10_080),
    ("seven_day_sonnet", "Weekly · Sonnet", 10_080),
];

/// The weekly window of a model that has no name of its own in the events.
const SCOPED: &str = "seven_day_overage_included";

const ANTHROPIC: &str = "Anthropic";

/// Reads never start more often than this, except for another model.
const INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Usage {
    reading: Option<ProviderUsage>,
    model: Option<String>,
    /// Requests go to Anthropic's own address, as far as the program told.
    stock: bool,
    asked: Option<Instant>,
    due: Option<Instant>,
    pub(super) revision: u64,
    pub(super) subscription: bool,
}

impl Usage {
    /// Notes that a reading is wanted, as soon as the last one is old enough.
    pub(super) fn want(&mut self, now: Instant) {
        if self.subscription {
            self.due
                .get_or_insert_with(|| self.asked.map_or(now, |last| (last + INTERVAL).max(now)));
        }
    }

    /// When to look again whether to ask.
    pub(super) fn wait(&self) -> Option<Instant> {
        self.due
    }

    /// Whether to ask now, which is then taken as done.
    pub(super) fn ask(&mut self, now: Instant) -> bool {
        if self.due.is_none_or(|due| due > now) {
            return false;
        }
        self.due = None;
        self.asked = Some(now);
        true
    }

    /// Where requests go, by the program's answer about its settings and the
    /// address in its environment. True when that changes what is shown.
    pub(super) fn address(&mut self, settings: &Value, environment: Option<&str>) -> bool {
        let before = self.snapshot();
        let effective = &settings["effective"];
        let configured = &effective["env"]["ANTHROPIC_BASE_URL"];
        self.stock = effective.is_object()
            && settings["withheld"] != true
            && (configured.is_null() || configured.is_string())
            && [configured.as_str(), environment]
                .into_iter()
                .flatten()
                .all(|address| address.is_empty() || is_host(address, "api.anthropic.com"));
        self.snapshot() != before
    }

    pub(super) fn account(&mut self, account: &Value) {
        self.revision = self.revision.wrapping_add(1);
        let source = string(account, "apiKeySource");
        let login = string(account, "tokenSource");
        let (provider, api) = match string(account, "apiProvider") {
            Some("bedrock") => ("Amazon Bedrock", true),
            Some("vertex") => ("Google Vertex AI", true),
            Some("foundry") => ("Microsoft Foundry", true),
            Some("firstParty") | None => (
                ANTHROPIC,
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
                // An API key alone does not say who bills: a proxy may take
                // the requests.
                self.stock
                    || reading.provider != ANTHROPIC
                    || reading.billing != Some(UsageBilling::Api)
            })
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
        if model.is_some() {
            // A request for the earlier model cannot give this scope's
            // reading, even if it is still in flight.
            self.asked = None;
            self.due = None;
        }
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
        if revision != self.revision {
            // Something newer was told meanwhile, but only a part of it all.
            return self.want(Instant::now());
        }
        if !self.subscription {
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
            reading.stale = false;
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
                let name = string(&row["scope"]["model"], "display_name").and_then(model_name);
                let id = match string(row, "kind") {
                    Some("session") if row["scope"].is_null() => "five_hour",
                    Some("weekly_all") if row["scope"].is_null() => "seven_day",
                    Some("weekly_scoped")
                        if name.is_some_and(|name| is_of(self.model.as_deref(), name)) =>
                    {
                        WINDOWS
                            .iter()
                            .map(|(id, _, _)| *id)
                            .filter(|id| id.starts_with("seven_day_"))
                            .find(|id| applicable(id, self.model.as_deref()))
                            .unwrap_or(SCOPED)
                    }
                    _ => continue,
                };
                let (label, duration) = WINDOWS
                    .iter()
                    .find(|(known, _, _)| *known == id)
                    .map_or_else(
                        || (format!("Weekly · {}", name.unwrap_or_default()), 10_080),
                        |(_, label, duration)| ((*label).to_owned(), *duration),
                    );
                if let Some(window) = window(
                    id,
                    &label,
                    duration,
                    reported_percent(row, "percent_precise", "percent"),
                    &row["resets_at"],
                ) {
                    put(&mut windows, window);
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
        let model = self.model.as_deref();
        // Only a reading names the model of the scoped window.
        let scoped = reading.windows.iter().find(|window| window.id == SCOPED);
        let scoped = scoped.map(|window| (SCOPED, window.label.clone(), 10_080));
        let known: Vec<_> = WINDOWS
            .into_iter()
            .filter(|(id, _, _)| applicable(id, model))
            .map(|(id, label, duration)| (id, label.to_owned(), duration))
            .chain(scoped)
            .collect();
        let rejected = string(info, "status") == Some("rejected");
        if let Some(active) = info["isUsingOverage"].as_bool() {
            reading.billing = Some(if active {
                UsageBilling::ExtraCredits
            } else {
                UsageBilling::Subscription
            });
            reading.triggered_windows.clear();
            if active && rejected {
                if let Some(id) = kind.filter(|kind| known.iter().any(|(id, _, _)| id == kind)) {
                    reading.triggered_windows.push(id.into());
                }
            }
        }
        for (id, label, duration) in &known {
            let (id, duration) = (*id, *duration);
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

/// The plan by its identifier, `max`, or by the name that the account has in
/// newer versions, `Claude Max`.
fn plan(value: Option<&str>) -> Option<&'static str> {
    let value = value?.to_ascii_lowercase();
    match value.strip_prefix("claude ").unwrap_or(&value) {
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

/// A model's name for the label of its window, without the maker's.
fn model_name(name: &str) -> Option<&str> {
    let name = name.trim();
    let name = name.strip_prefix("Claude ").unwrap_or(name).trim();
    (name.len() <= 40
        && name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" .-".contains(&byte)))
    .then_some(name)
}

/// Whether `name`, such as `Fable` or `Fable 5`, is that of the model's
/// identifier. A name without a version is that of every version.
fn is_of(model: Option<&str>, name: &str) -> bool {
    let Some(((family, version), (words, known))) = model.map(|model| (parts(name), parts(model)))
    else {
        return false;
    };
    family.iter().all(|word| words.contains(word)) && (version.is_empty() || version == known)
}

/// The words of a model's name or identifier, and its version, without a date
/// and without zeros at its end: `4` and `4.0` are one.
fn parts(text: &str) -> (Vec<String>, Vec<u32>) {
    let (mut words, mut version, mut ended) = (Vec::new(), Vec::new(), false);
    for part in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        match part.parse() {
            Ok(number) if !ended && part.len() < 8 => version.push(number),
            _ => {
                ended |= !version.is_empty();
                if part.bytes().any(|byte| byte.is_ascii_alphabetic()) {
                    words.push(part.to_ascii_lowercase());
                }
            }
        }
    }
    while version.last() == Some(&0) {
        version.pop();
    }
    (words, version)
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

    fn subscribed(model: Option<&str>) -> Usage {
        let mut usage = Usage::default();
        usage.account(&json!({"apiProvider": "firstParty", "subscriptionType": "max"}));
        usage.model(model);
        usage
    }

    #[test]
    fn an_api_key_is_paid_anthropic_use_only_at_the_address_of_anthropic() {
        let own = "https://api.anthropic.com";
        let proxy = "https://proxy.invalid";
        let effective =
            |address: &str| json!({"effective": {"env": {"ANTHROPIC_BASE_URL": address}}});
        for (settings, environment, expected) in [
            (json!({"effective": {}}), None, true),
            (json!({"effective": {}}), Some(own), true),
            (effective(own), None, true),
            (json!({"effective": {}}), Some(proxy), false),
            (effective(proxy), None, false),
            (effective(proxy), Some(own), false),
            // The address is not known.
            (Value::Null, None, false),
            (json!({"effective": {}, "withheld": true}), None, false),
        ] {
            let mut usage = Usage::default();
            usage.account(&json!({"apiKeySource": "ANTHROPIC_API_KEY"}));
            assert!(usage.snapshot().is_none(), "before the settings are known");
            assert_eq!(usage.address(&settings, environment), expected);
            let billing = usage.snapshot().and_then(|usage| usage.billing);
            assert_eq!(billing, expected.then_some(UsageBilling::Api));
        }
        // The address of Anthropic says nothing about another provider.
        let mut usage = Usage::default();
        usage.account(&json!({"apiProvider": "bedrock"}));
        assert!(usage.snapshot().is_some());
    }

    #[test]
    fn the_weekly_window_of_any_current_model_is_shown_and_follows_events() {
        let report = json!({"rate_limits": {"limits": [
            {"kind": "weekly_scoped", "scope": {"model": {"display_name": "Claude Fable"}}, "percent": 40},
            {"kind": "weekly_scoped", "scope": {"model": {"display_name": "Opus"}}, "percent": 10},
            {"kind": "weekly_scoped", "scope": {"model": {"display_name": ""}}, "percent": 20},
            {"kind": "weekly_scoped", "scope": {"model": {"display_name": "Fable\n<b>"}}, "percent": 30}
        ]}});
        let shown = |usage: &Usage| -> Vec<_> {
            let reading = usage.snapshot().expect("a reading");
            let windows = reading.windows.into_iter();
            windows
                .map(|window| (window.label, window.remaining_percent))
                .collect()
        };
        let mut usage = subscribed(Some("claude-fable-5"));
        usage.report(usage.revision, &report);
        assert_eq!(shown(&usage), [("Weekly · Fable".to_owned(), Some(60.0))]);

        usage.limit_event(&json!({
            "rateLimitType": "seven_day_overage_included",
            "status": "rejected",
            "isUsingOverage": true
        }));
        assert_eq!(shown(&usage), [("Weekly · Fable".to_owned(), Some(0.0))]);
        let reading = usage.snapshot().unwrap();
        assert_eq!(reading.triggered_windows, [reading.windows[0].id.as_str()]);

        usage.model(Some("claude-opus-4-8"));
        assert!(usage.snapshot().is_none());
        usage.report(usage.revision, &report);
        assert_eq!(shown(&usage), [("Weekly · Opus".to_owned(), Some(90.0))]);
    }

    #[test]
    fn a_quota_with_a_version_is_that_of_this_version_alone() {
        for (model, name, expected) in [
            ("claude-opus-4-5", "Opus 5.4", false),
            ("claude-opus-5-4", "Opus 4", false),
            ("claude-opus-5-4", "Opus 5", false),
            ("claude-opus-5", "Opus 5.4", false),
            ("claude-opus-4-5", "Opus 4.5", true),
            ("claude-opus-4-5-20251101", "Opus 4.5", true),
            ("claude-opus-4-5[1m]", "Opus 4.5", true),
            ("claude-opus-4-20250514", "Opus 4", true),
            ("claude-opus-4-0", "Opus 4", true),
            ("claude-3-5-sonnet-20241022", "Sonnet 3.5", true),
            ("claude-3-5-sonnet-20241022", "Sonnet 5.3", false),
            ("claude-sonnet-4-5", "Opus 4.5", false),
            ("claude-opus-4-5", "Opus", true),
            ("claude-opus-5-4", "Opus", true),
            ("opus", "Opus", true),
            ("opus", "Opus 4.5", false),
        ] {
            assert_eq!(is_of(Some(model), name), expected, "{model} {name}");
        }
    }

    #[test]
    fn a_plan_is_known_by_its_identifier_and_by_its_name() {
        for (told, expected) in [
            ("max", Some("Max")),
            ("Claude Max", Some("Max")),
            ("Claude Pro", Some("Pro")),
            ("Claude Team", Some("Team")),
            ("Claude Enterprise", Some("Enterprise")),
            ("Claude subscription", None),
        ] {
            let mut usage = Usage::default();
            usage.account(&json!({"apiProvider": "firstParty", "subscriptionType": told}));
            assert!(usage.subscription, "{told}");
            assert_eq!(usage.reading.unwrap().plan.as_deref(), expected, "{told}");
        }
        let mut usage = Usage::default();
        usage.account(&json!({"apiProvider": "firstParty", "subscriptionType": "Claude API"}));
        assert!(!usage.subscription);
    }

    #[test]
    fn a_reading_wanted_too_early_is_asked_for_once_later() {
        let start = Instant::now();
        let mut usage = subscribed(None);
        usage.want(start);
        assert!(usage.ask(start));
        assert_eq!(usage.wait(), None);

        usage.want(start + INTERVAL / 2);
        usage.want(start + INTERVAL * 2 / 3);
        assert_eq!(usage.wait(), Some(start + INTERVAL));
        assert!(!usage.ask(start + INTERVAL / 2));
        assert!(usage.ask(start + INTERVAL));
        assert_eq!(usage.wait(), None, "an idle agent is not asked again");

        // Another model does not wait.
        usage.model(Some("claude-opus-4-8"));
        usage.want(start + INTERVAL);
        assert_eq!(usage.wait(), Some(start + INTERVAL));
    }

    #[test]
    fn an_answer_that_an_event_overtook_is_asked_for_again() {
        let mut usage = subscribed(None);
        let start = Instant::now();
        usage.want(start);
        assert!(usage.ask(start));
        let revision = usage.revision;
        usage.limit_event(&json!({"rateLimitType": "five_hour", "utilization": 0.5}));
        assert_eq!(usage.wait(), None);
        usage.report(
            revision,
            &json!({"rate_limits": {"seven_day": {"utilization": 25}}}),
        );
        assert_eq!(usage.wait(), Some(start + INTERVAL));
        assert_eq!(usage.snapshot().unwrap().windows.len(), 1);
    }

    #[test]
    fn a_plan_without_quota_is_not_stale() {
        let mut usage = subscribed(None);
        usage.limit_event(&json!({
            "rateLimitType": "five_hour", "status": "rejected", "isUsingOverage": true
        }));
        usage.report(usage.revision, &Value::Null);
        assert!(usage.snapshot().unwrap().stale);
        usage.report(usage.revision, &json!({"rate_limits_available": false}));
        assert!(!usage.snapshot().unwrap().stale);
    }
}
