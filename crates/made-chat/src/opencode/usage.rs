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
    /// `None` when the account does not pay for the requests. Both have only
    /// what `route` keeps.
    fn of(provider: Option<&Value>, model: Option<&Value>) -> Option<Self> {
        let account = provider.filter(|provider| provider["integrationID"] == "opencode");
        let Some(provider) = account else {
            // The plugin looks at the address itself.
            return Some(Self::Key);
        };
        // What a model sets goes before what its provider sets.
        let parts = [model, Some(provider)].into_iter().flatten();
        if parts.clone().any(|part| part[ELSEWHERE] == true) {
            return None;
        }
        let workspace = parts.filter_map(|part| str_of(part, WORKSPACE)).next();
        Some(Self::Account(workspace.map(str::to_owned)))
    }
}

/// Whether the requests go to another address, or with credentials of their
/// own.
const ELSEWHERE: &str = "elsewhere";
/// The workspace that the requests name.
const WORKSPACE: &str = "workspace";

/// Who pays for the requests of a provider or model, without its settings and
/// headers, which may hold keys. Empty for others than Go, which has its
/// identifier under `name`.
pub(super) fn route(of: &Map<String, Value>, name: &str) -> Map<String, Value> {
    let mut route = Map::new();
    if of.get(name).is_none_or(|id| id != GO) {
        return route;
    }
    let header = |name: &str| {
        let mut headers = of.get("headers")?.as_object()?.iter();
        let (_, value) = headers.find(|(key, _)| key.eq_ignore_ascii_case(name))?;
        Some(value)
    };
    let address = of.get("settings").and_then(|all| str_of(all, "baseURL"));
    let elsewhere = address.is_some_and(|address| !is_host(address, "opencode.ai"))
        || header("authorization").is_some();
    route.insert(ELSEWHERE.into(), elsewhere.into());
    let workspace = header("x-opencode-org-id").map(|value| (WORKSPACE, value));
    let payer = of
        .get("integrationID")
        .map(|value| ("integrationID", value));
    for (key, value) in [workspace, payer].into_iter().flatten() {
        route.insert(key.into(), value.clone());
    }
    route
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

    fn routed(whole: &Value) -> Value {
        Value::Object(route(whole.as_object().unwrap(), "id"))
    }

    #[test]
    fn only_who_pays_for_go_is_kept() {
        let whole = |id: &str| {
            json!({
                "id": id,
                "integrationID": "opencode",
                "settings": {
                    "baseURL": "https://user:private-marker@opencode.ai/v1",
                    "apiKey": "private-marker"
                },
                "headers": {"X-OpenCode-Org-ID": "org_1", "Authorization": "private-marker"}
            })
        };
        assert_eq!(
            routed(&whole("opencode-go")),
            json!({"integrationID": "opencode", "workspace": "org_1", "elsewhere": true})
        );
        assert_eq!(routed(&whole("acme")), json!({}));
    }

    #[test]
    fn an_account_pays_only_for_its_own_requests_to_opencode() {
        let part = |address: &str, headers: Value| {
            routed(&json!({
                "id": GO,
                "integrationID": "opencode",
                "settings": {"baseURL": address, "transport": "websocket"},
                "headers": headers
            }))
        };
        let address = "https://opencode.ai/inference/go/openai/v1";
        let org = |id: &str| json!({"x-opencode-org-id": id});
        let account = |id: &str| Some(Source::Account(Some(id.into())));
        let own = part(address, org("org_1"));
        let plain = routed(&json!({"id": GO}));
        assert!(Source::of(Some(&own), None) == account("org_1"));
        assert!(Source::of(Some(&own), Some(&plain)) == account("org_1"));
        // The model names another workspace.
        let model = part(address, org("org_2"));
        assert!(Source::of(Some(&own), Some(&model)) == account("org_2"));

        let other = part("https://proxy.invalid/v1", org("org_1"));
        let keyed = part(address, json!({"AUTHORIZATION": "Bearer mine"}));
        for foreign in [&other, &keyed] {
            assert!(Source::of(Some(&own), Some(foreign)).is_none());
            assert!(Source::of(Some(foreign), Some(&plain)).is_none());
        }

        let key = routed(&json!({"id": GO, "integrationID": "opencode-go"}));
        assert!(Source::of(Some(&key), None) == Some(Source::Key));
        assert!(Source::of(None, None) == Some(Source::Key));
    }
}
