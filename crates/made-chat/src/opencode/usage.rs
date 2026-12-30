//! OpenCode Go quotas, read inside its service under the effective connection.
//!
//! For an OpenCode account the service tells them itself. For a key of Go it
//! does not: then Made's plugin reads them, in a service that Made started.

use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Map, Value};

use crate::usage::is_host;
use crate::{Event, ProviderUsage, UsageWindow};

use super::content::str_of;
use super::worker::{Input, Worker};

const GO: &str = "opencode-go";
const RPC: &str = "/api/rpc/made-provider-usage/read";
const LIMITS: &str = "/api/experimental/usage/limits";
const MIN_INTERVAL: Duration = Duration::from_secs(60);
const SCOPE_INTERVAL: Duration = Duration::from_secs(2);
/// The service itself gives up after 15 seconds.
const ACCOUNT_LIMIT: Duration = Duration::from_secs(16);

/// Who pays for the models of Go.
#[derive(Clone, PartialEq)]
enum Source {
    /// The OpenCode account, with the workspace that the requests name.
    Account(Option<String>),
    Key,
}

impl Source {
    /// `None` when requests go to another address, which Go does not pay for.
    fn of(provider: Option<&Value>, model: Option<&Value>) -> Option<Self> {
        let account = provider.filter(|provider| provider["integrationID"] == "opencode");
        let Some(provider) = account else {
            // The plugin looks at the address itself.
            return Some(Self::Key);
        };
        let address = |of: &Value| of["settings"]["baseURL"].as_str().map(str::to_owned);
        [Some(provider), model]
            .into_iter()
            .flatten()
            .filter_map(address)
            .all(|address| is_host(&address, "opencode.ai"))
            .then(|| Self::Account(str_of(&provider["headers"], ORG).map(str::to_owned)))
    }
}

/// The header with the workspace of an account.
const ORG: &str = "x-opencode-org-id";

/// Where the requests of a provider or model go and who pays, without the rest
/// of its settings, which may hold keys. Empty for others than Go, which has
/// its identifier under `name`.
pub(super) fn route(of: &Map<String, Value>, name: &str) -> Map<String, Value> {
    if of.get(name).is_none_or(|id| id != GO) {
        return Map::new();
    }
    let part = |part: &str, key: &str| {
        let value = of.get(part)?.get(key)?.clone();
        Some((part.to_owned(), json!({ key: value })))
    };
    let payer = of.get_key_value("integrationID");
    let payer = payer.map(|(key, value)| (key.clone(), value.clone()));
    let parts = [part("settings", "baseURL"), part("headers", ORG), payer];
    parts.into_iter().flatten().collect()
}

#[derive(Default)]
pub(super) struct Watch {
    /// The folder, the model and who pays for it.
    location: Option<(String, String, Source)>,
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
            .and_then(|id| {
                let named = |of: &&Value, name: &str| str_of(of, "id") == Some(name);
                let provider = self.offer.providers.iter().find(|one| named(one, GO));
                let mut models = self.offer.models.iter();
                let model =
                    models.find(|one| named(one, id) && str_of(one, "providerID") == Some(GO));
                let source = Source::of(provider, model)?;
                let path = match source {
                    Source::Account(_) => LIMITS,
                    Source::Key => RPC,
                };
                Some((self.at_folder(path), id.to_owned(), source))
            });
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
        let (Some((path, model, source)), Some(client)) =
            (watch.location.clone(), self.client.clone())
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
                let answer = match source {
                    Source::Account(workspace) => client
                        .request_within(ACCOUNT_LIMIT, "GET", &path, None)
                        .ok()
                        .and_then(|value| account_report(&value, workspace.as_deref())),
                    Source::Key => {
                        let body = json!({"input":{"providerID":GO,"modelID":model}});
                        client
                            .request_within(Duration::from_secs(6), "POST", &path, Some(&body))
                            .ok()
                            .and_then(|value| report(&value))
                    }
                };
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
    quota(&response["output"]["windows"], |meter| {
        str_of(meter, "resetsAt")
            .and_then(crate::text::moment)
            .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
    })
}

/// What the service tells of the account, when it is of the `workspace` that
/// the requests name.
fn account_report(response: &Value, workspace: Option<&str>) -> Option<ProviderUsage> {
    let told = &response["data"];
    if workspace.is_some_and(|workspace| told["workspace"]["id"] != workspace) {
        return None;
    }
    quota(&told["go"], |meter| {
        meter["resetsAt"]
            .as_f64()
            .map(|time| (time / 1000.0) as u64)
    })
}

fn quota(usage: &Value, resets: impl Fn(&Value) -> Option<u64>) -> Option<ProviderUsage> {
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
        let resets_at = resets(meter);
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

    #[test]
    fn an_account_tells_the_quota_of_the_workspace_that_pays() {
        let answer = json!({"data":{
            "workspace":{"id":"org_1","name":"private-marker"},
            "go":{
                "rolling":{"percent":0,"limited":false,"resetsAt":1_798_621_259_000_u64},
                "weekly":{"percent":8,"limited":false,"resetsAt":1_799_020_800_000_u64},
                "monthly":{"percent":100,"limited":true,"resetsAt":1_800_581_470_000_u64}
            },
            "budgets":[]
        }});
        let usage = account_report(&answer, Some("org_1")).unwrap();
        let left: Vec<_> = usage
            .windows
            .iter()
            .map(|one| one.remaining_percent)
            .collect();
        assert_eq!(left, [Some(100.0), Some(92.0), Some(0.0)]);
        assert_eq!(usage.windows[0].resets_at, Some(1_798_621_259));
        assert!(!serde_json::to_string(&usage)
            .unwrap()
            .contains("private-marker"));
        assert!(account_report(&answer, None).is_some());
        assert!(account_report(&answer, Some("org_2")).is_none());
        // Without Go, or signed out.
        assert!(account_report(&json!({"data":{"budgets":[]}}), None).is_none());
        assert!(account_report(&json!({"data":null}), None).is_none());
    }

    #[test]
    fn only_the_address_and_the_payer_of_go_are_kept() {
        let whole = |id: &str| {
            let whole = json!({
                "id": id,
                "integrationID": "opencode",
                "settings": {"baseURL": "https://opencode.ai/v1", "apiKey": "private-marker"},
                "headers": {"x-opencode-org-id": "org_1", "authorization": "private-marker"}
            });
            route(whole.as_object().unwrap(), "id")
        };
        let kept = Value::Object(whole("opencode-go"));
        assert_eq!(kept["integrationID"], "opencode");
        assert_eq!(kept["settings"]["baseURL"], "https://opencode.ai/v1");
        assert_eq!(kept["headers"][ORG], "org_1");
        assert!(!kept.to_string().contains("private-marker"));
        assert!(whole("acme").is_empty());
    }

    #[test]
    fn an_account_pays_only_at_the_address_of_opencode() {
        let provider = |address: &str| {
            json!({
                "integrationID": "opencode",
                "settings": {"baseURL": address, "transport": "websocket"},
                "headers": {"x-opencode-org-id": "org_1"}
            })
        };
        let own = provider("https://opencode.ai/inference/go/openai/v1");
        let other = provider("https://proxy.invalid/v1");
        let account = Some(Source::Account(Some("org_1".into())));
        assert!(Source::of(Some(&own), None) == account);
        assert!(Source::of(Some(&own), Some(&own)) == account);
        assert!(Source::of(Some(&own), Some(&other)).is_none());
        assert!(Source::of(Some(&other), None).is_none());
        let key = json!({"integrationID": "opencode-go"});
        assert!(Source::of(Some(&key), None) == Some(Source::Key));
        assert!(Source::of(None, None) == Some(Source::Key));
    }
}
