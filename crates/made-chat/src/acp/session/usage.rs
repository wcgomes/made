//! Account quota queries are independent of prompts and bounded by `Beside`.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{Event, OptionKind, ProviderUsage};

use super::{Ours, Phase, Session};
use crate::acp::{beside, is_supported};

/// A finished answer can request a refresh, but consecutive reads should
/// never start more often than this, even if the first one failed.
const MIN_INTERVAL: Duration = Duration::from_secs(60);
const BILLING_TIMEOUT: Duration = Duration::from_secs(16);

#[derive(Default)]
pub(super) struct Usage {
    model: Option<String>,
    scope: u64,
    running: bool,
    billing_request: Option<(u64, Instant)>,
    billing_unsupported: bool,
    cli_disabled: bool,
    after: Option<Instant>,
    due: Option<Instant>,
    shown: Option<ProviderUsage>,
}

impl Usage {
    /// Wait only when an opening, model change or finished turn requested a read.
    pub(super) fn wait(&self) -> Option<Instant> {
        self.billing_request
            .map(|(_, deadline)| deadline)
            .or_else(|| self.due.filter(|_| !self.running))
    }

    fn changed(&mut self, model: Option<&str>) -> bool {
        if self.scope != 0 && self.model.as_deref() == model {
            return false;
        }
        self.model = model.map(str::to_owned);
        self.scope += 1;
        true
    }
}

impl Session {
    pub(super) fn usage_model_changed(&mut self) {
        if !matches!(self.phase, Phase::Open) {
            return;
        }
        let model = self.settings.current(OptionKind::Model);
        if self.usage.changed(model) {
            self.usage.due = None;
            if self.usage.shown.take().is_some() {
                self.emit(Event::ProviderUsage(None));
            }
            self.ask_usage();
        }
    }

    pub(super) fn ask_usage(&mut self) {
        let applicable = self
            .usage
            .model
            .as_deref()
            .is_some_and(|model| self.agent.usage_model(model));
        let supported = is_supported(&self.version, self.agent.usage_needed());
        if self.start.usage_enabled && supported && applicable {
            let now = Instant::now();
            self.usage
                .due
                .get_or_insert_with(|| self.usage.after.map_or(now, |time| time.max(now)));
        }
    }

    pub(super) fn look_at_usage(&mut self) {
        let Some(due) = self.usage.wait() else { return };
        let now = Instant::now();
        if now < due {
            return;
        }
        if self.usage.billing_request.is_some() {
            self.billing_unanswered();
            return;
        }
        self.usage.due = None;
        self.usage.after = Some(now + MIN_INTERVAL);
        self.usage.running = true;
        let scope = self.usage.scope;
        if let Some(check) = self.agent.usage_scope_check() {
            self.sent += 1;
            self.ours.insert(self.sent, Ours::UsageScope(scope));
            self.beside
                .usage_scope(self.sent, self.agent.usage_no_update(), check);
            return;
        }
        self.ask_usage_source(scope);
    }

    pub(super) fn usage_scope_told(&mut self, scope: u64, answer: Result<&Value, &Value>) {
        if self.usage.scope != scope {
            self.usage.running = false;
            return;
        }
        if let Some(answer) = answer
            .ok()
            .filter(|answer| answer["stock"].as_bool() == Some(true))
        {
            self.usage.cli_disabled = answer["cliUsage"].as_bool() != Some(true);
            self.ask_usage_source(scope);
        } else {
            self.usage.running = false;
            self.set_usage(None);
        }
    }

    fn ask_usage_source(&mut self, scope: u64) {
        if let Some(method) = self
            .agent
            .usage_method()
            .filter(|_| !self.usage.billing_unsupported)
        {
            if let Some(id) = self.ask(method, json!({}), Ours::UsageBilling(scope)) {
                self.usage.billing_request = Some((id, Instant::now() + BILLING_TIMEOUT));
                return;
            }
            self.ours.remove(&self.sent);
        }
        self.ask_usage_cli(scope);
    }

    pub(super) fn billing_told(&mut self, scope: u64, answer: Result<&Value, &Value>) {
        self.usage.billing_request = None;
        if answer.err().and_then(|error| error["code"].as_i64()) == Some(-32601) {
            self.usage.billing_unsupported = true;
        }
        if self.usage.scope == scope {
            if let Some(usage) = answer
                .ok()
                .and_then(|value| self.agent.session_usage(value))
            {
                self.usage.running = false;
                self.set_usage(Some(usage));
                return;
            }
        }
        self.usage_cli_if_current(scope);
    }

    pub(super) fn usage_too_long(&mut self, id: Option<&Value>) -> bool {
        let Some(id) = id.and_then(Value::as_u64) else {
            return false;
        };
        if !self
            .usage
            .billing_request
            .is_some_and(|(pending, _)| pending == id)
        {
            return false;
        }
        self.billing_unanswered();
        true
    }

    fn billing_unanswered(&mut self) {
        if let Some(Ours::UsageBilling(scope)) = self
            .usage
            .billing_request
            .take()
            .and_then(|(id, _)| self.ours.remove(&id))
        {
            self.usage_cli_if_current(scope);
        }
    }

    fn usage_cli_if_current(&mut self, scope: u64) {
        if self.usage.scope == scope {
            self.ask_usage_cli(scope);
        } else {
            self.usage.running = false;
        }
    }

    fn ask_usage_cli(&mut self, scope: u64) {
        if self.usage.cli_disabled {
            self.usage.running = false;
            self.set_usage(None);
            return;
        }
        self.sent += 1;
        self.ours.insert(self.sent, Ours::Usage(scope));
        self.beside.usage(
            self.sent,
            self.agent.usage_args(),
            self.agent.usage_no_update(),
        );
    }

    pub(super) fn usage_told(&mut self, scope: u64, answer: Result<&Value, &Value>) {
        self.usage.running = false;
        if self.usage.scope != scope {
            return;
        }
        // The CLI report does not identify its account. When it fails, clear
        // the reading because it may be from a login that no longer applies.
        let usage = answer
            .ok()
            .and_then(beside::text)
            .and_then(|text| serde_json::from_str(text).ok())
            .and_then(|value| {
                self.agent
                    .provider_usage(&value, self.usage.model.as_deref())
            });
        self.set_usage(usage);
    }

    fn set_usage(&mut self, usage: Option<ProviderUsage>) {
        if self.usage.shown != usage {
            self.usage.shown.clone_from(&usage);
            self.emit(Event::ProviderUsage(usage));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_model_away_and_back_invalidates_both_earlier_reads() {
        let mut usage = Usage::default();
        assert!(usage.changed(Some("first")));
        let first = usage.scope;
        assert!(!usage.changed(Some("first")));
        assert!(usage.changed(Some("second")));
        let second = usage.scope;
        assert!(usage.changed(Some("first")));
        assert!(usage.scope > second && second > first);
    }

    #[test]
    fn no_second_read_starts_while_a_command_is_running() {
        let due = Instant::now() + MIN_INTERVAL;
        let mut usage = Usage {
            due: Some(due),
            running: true,
            ..Usage::default()
        };
        assert_eq!(usage.wait(), None);
        usage.running = false;
        assert_eq!(usage.wait(), Some(due));
    }

    #[test]
    fn connection_request_can_time_out_while_a_refresh_is_queued() {
        let deadline = Instant::now() + BILLING_TIMEOUT;
        let usage = Usage {
            billing_request: Some((1, deadline)),
            due: Some(deadline + MIN_INTERVAL),
            running: true,
            ..Usage::default()
        };
        assert_eq!(usage.wait(), Some(deadline));
    }
}
