//! OpenCode Go quotas, read inside its service under the effective connection.

use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::{Event, ProviderUsage, UsageWindow};

use super::content::str_of;
use super::worker::{Input, Worker};

const GO: &str = "opencode-go";
const RPC: &str = "/api/rpc/made-provider-usage/read";
const MIN_INTERVAL: Duration = Duration::from_secs(60);
const SCOPE_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Watch {
    location: Option<(String, String)>,
    scope: u64,
    last: Option<Instant>,
    due: Option<Instant>,
    pending: bool,
    retry_startup: bool,
    reading: Option<ProviderUsage>,
}

impl Watch {
    pub(super) fn wait(&self) -> Option<Instant> {
        self.due.filter(|_| !self.pending)
    }
}

impl Worker {
    pub(super) fn refresh_provider_usage(&mut self) {
        let model = self.offer.model(&self.used);
        let location = str_of(model, "id")
            .filter(|_| str_of(model, "providerID") == Some(GO))
            .map(|id| (self.at_folder(RPC), id.to_owned()));
        if location != self.provider_usage.location {
            self.clear_provider_usage();
            self.provider_usage.location = location;
            self.provider_usage.retry_startup = true;
            let now = Instant::now();
            self.provider_usage.due = self.provider_usage.location.as_ref().map(|_| {
                self.provider_usage
                    .last
                    .map_or(now, |last| (last + SCOPE_INTERVAL).max(now))
            });
        }
        let watch = &mut self.provider_usage;
        if watch.location.is_some() {
            let now = Instant::now();
            watch.due.get_or_insert_with(|| {
                watch
                    .last
                    .map_or(now, |last| (last + MIN_INTERVAL).max(now))
            });
        }
    }

    pub(super) fn clear_provider_usage(&mut self) {
        let watch = &mut self.provider_usage;
        watch.scope = watch.scope.wrapping_add(1);
        watch.location = None;
        watch.due = None;
        if watch.reading.take().is_some() {
            self.emit(Event::ProviderUsage(None));
        }
    }

    pub(super) fn look_at_provider_usage(&mut self) {
        let watch = &mut self.provider_usage;
        let now = Instant::now();
        if watch.wait().is_none_or(|due| due > now) {
            return;
        }
        watch.due = None;
        let (Some((path, model)), Some(client)) = (watch.location.clone(), self.client.clone())
        else {
            return;
        };
        watch.pending = true;
        watch.last = Some(now);
        let scope = watch.scope;
        let inputs = self.sender.clone();
        let launched = std::thread::Builder::new()
            .name("opencode-provider-usage".into())
            .spawn(move || {
                let body = json!({"input":{"providerID":GO,"modelID":model}});
                let answer = client
                    .request_within(Duration::from_secs(6), "POST", &path, Some(&body))
                    .ok()
                    .and_then(|value| report(&value));
                let _ = inputs.send(Input::ProviderUsage(scope, answer));
            });
        if launched.is_err() {
            self.provider_usage_told(scope, None);
        }
    }

    pub(super) fn provider_usage_told(&mut self, scope: u64, reading: Option<ProviderUsage>) {
        let watch = &mut self.provider_usage;
        watch.pending = false;
        if scope != watch.scope {
            return;
        }
        // Plugin registration can still be in progress when the worker opens.
        if std::mem::take(&mut watch.retry_startup) && reading.is_none() {
            watch.due = Some(Instant::now() + Duration::from_secs(3));
        }
        if watch.reading != reading {
            watch.reading.clone_from(&reading);
            self.emit(Event::ProviderUsage(reading));
        }
    }
}

fn report(response: &Value) -> Option<ProviderUsage> {
    let usage = &response["output"]["windows"];
    let windows: Vec<_> = [
        ("rolling", "5 hours", Some(300)),
        ("weekly", "Weekly", Some(10_080)),
        ("monthly", "Monthly", None),
    ]
    .into_iter()
    .filter_map(|(id, label, duration_minutes)| {
        let meter = &usage[id];
        let remaining_percent = meter["percent"]
            .as_f64()
            .filter(|percent| (0.0..=100.0).contains(percent))
            .map(|percent| 100.0 - percent);
        let resets_at = str_of(meter, "resetsAt")
            .and_then(crate::text::moment)
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs());
        (remaining_percent.is_some() || resets_at.is_some()).then(|| UsageWindow {
            id: id.into(),
            label: label.into(),
            duration_minutes,
            resets_at,
            remaining_percent,
        })
    })
    .collect();
    windows
        .iter()
        .any(|window| window.remaining_percent.is_some())
        .then_some(ProviderUsage {
            provider: "OpenCode Go".into(),
            plan: None,
            windows,
            balance: None,
            billing: None,
            fallback_enabled: None,
            triggered_windows: Vec::new(),
            stale: false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_reports_only_known_meter_fields() {
        let source = json!({"output":{"windows":{
            "rolling":{"percent":20,"resetsAt":"2027-01-01T00:00:00Z","key":"private-marker"},
            "weekly":{"percent":100},
            "monthly":{"percent":42},
            "other":{"percent":22}
        }}});
        let usage = report(&source).unwrap();
        assert_eq!(usage.windows.len(), 3);
        assert_eq!(usage.windows[0].remaining_percent, Some(80.0));
        assert_eq!(usage.windows[1].remaining_percent, Some(0.0));
        assert_eq!(usage.windows[2].remaining_percent, Some(58.0));
        assert!(!serde_json::to_string(&usage)
            .unwrap()
            .contains("private-marker"));
        assert!(report(&json!({"output":{}})).is_none());
    }
}
