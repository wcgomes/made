//! Antigravity's documented `agy usage --json` subcommand.

use serde_json::Value;

use crate::acp::{flag, list, quota_reset, string};
use crate::{ProviderUsage, UsageWindow};

pub(super) fn read(value: &Value, model: Option<&str>) -> Option<ProviderUsage> {
    if string(value, "status") != Some("SUCCESS")
        || string(&value["command"], "name") != Some("usage")
    {
        return None;
    }
    let model = model?.to_ascii_lowercase();
    let data = &value["command"]["data"];
    let buckets = || {
        list(data, "groups")
            .iter()
            .flat_map(|group| list(group, "buckets"))
    };

    // Plans may report either individual model quotas or shared pools. An
    // exact model bucket is authoritative where the response supplies one.
    let same_model =
        |bucket: &&Value| string(bucket, "id").is_some_and(|id| id.eq_ignore_ascii_case(&model));
    let direct: Vec<_> = buckets().filter(same_model).collect();
    let pool = pool(&model);
    let relevant: Vec<_> = if direct.is_empty() {
        let pool = pool?;
        buckets()
            .filter(|bucket| {
                matches!(string(bucket, "id").and_then(|id| id.split_once('-')), Some((prefix, window))
                    if prefix == pool && matches!(window, "5h" | "weekly"))
            })
            .collect()
    } else {
        direct
    };
    let windows: Vec<_> = relevant.into_iter().filter_map(window).collect();
    if !windows
        .iter()
        .any(|window| window.remaining_percent.is_some())
    {
        return None;
    }
    Some(ProviderUsage {
        provider: "Antigravity".into(),
        plan: None,
        windows,
        balance: None,
        billing: None,
        fallback_enabled: None,
        triggered_windows: Vec::new(),
        stale: false,
    })
}

/// The quota groups documented for these model families. Unknown, preview,
/// and newly introduced families require their own reported model bucket.
fn pool(model: &str) -> Option<&'static str> {
    const GEMINI: &[&str] = &[
        "gemini-4-neon",
        "gemini-4-carbon",
        "gemini-4-helium",
        "gemini-4-hydrogen",
        "gemini-pro-orchestrator",
    ];
    if GEMINI.iter().any(|id| {
        model == *id
            || model
                .strip_prefix(id)
                .is_some_and(|suffix| suffix.starts_with('-'))
    }) {
        return Some("gemini");
    }
    if model.starts_with("claude-") || model.starts_with("gpt-oss") {
        return Some("3p");
    }
    None
}

fn window(value: &Value) -> Option<UsageWindow> {
    if flag(value, "disabled") {
        return None;
    }
    let id = string(value, "id")?;
    let kind = string(value, "window").or_else(|| id.split_once('-').map(|(_, kind)| kind));
    let (label, duration_minutes) = match kind {
        Some("5h") => ("5 hours", Some(300)),
        Some("weekly") => ("Weekly", Some(7 * 24 * 60)),
        Some("monthly") => ("Monthly", None),
        _ => ("Model quota", None),
    };
    let remaining_percent = value["remaining_fraction"]
        .as_f64()
        .filter(|fraction| (0.0..=1.0).contains(fraction))
        .map(|fraction| fraction * 100.0);
    let resets_at = quota_reset(value, "reset_time");
    (remaining_percent.is_some() || resets_at.is_some()).then(|| UsageWindow {
        // An opaque model ID is useful only for matching this source, so the
        // event carries IDs chosen from the displayable quota kinds.
        id: label.into(),
        label: label.into(),
        duration_minutes,
        resets_at,
        remaining_percent,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_applicable_windows_are_reported_and_unknown_percent_stays_unknown() {
        let value = json!({"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"buckets":[
                {"id":"gemini-5h","window":"5h","remaining_fraction":0.0,"reset_time":"2026-12-19T08:09:02Z"},
                {"id":"gemini-weekly","window":"weekly","reset_time":"2026-12-26T03:09:02Z"}
            ]},
            {"buckets":[
                {"id":"3p-5h","window":"5h","remaining_fraction":0.61,"reset_time":"1970-01-01T00:00:00Z"},
                {"id":"3p-weekly","window":"weekly","remaining_fraction":1.0,"disabled":true}
            ]}
        ]}}});
        let gemini = read(&value, Some("gemini-4-neon-high")).unwrap();
        assert_eq!(gemini.windows.len(), 2);
        assert_eq!(gemini.windows[0].remaining_percent, Some(0.0));
        assert_eq!(gemini.windows[0].duration_minutes, Some(300));
        assert_eq!(gemini.windows[1].remaining_percent, None);
        let third_party = read(&value, Some("claude-opus-5-5")).unwrap();
        assert_eq!(third_party.windows.len(), 1);
        assert_eq!(third_party.windows[0].remaining_percent, Some(61.0));
        assert_eq!(third_party.windows[0].resets_at, None);
        assert!(third_party.billing.is_none());
        assert!(read(&value, Some("unknown")).is_none());
        assert!(read(&value, Some("gemini-4-argon")).is_none());
        assert!(read(&value, Some("gemini-pro-orchestrator")).is_some());
    }

    #[test]
    fn individual_model_bucket_beats_shared_pool() {
        let value = json!({"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"buckets":[
                {"id":"gemini-weekly","remaining_fraction":0.5},
                {"id":"gemini-4-neon-high","remaining_fraction":0.75},
                {"id":"gemini-4-neon-low","remaining_fraction":0.2}
            ]}
        ]}}});
        let read = read(&value, Some("gemini-4-neon-high")).unwrap();
        assert_eq!(read.windows.len(), 1);
        assert_eq!(read.windows[0].remaining_percent, Some(75.0));
    }
}
