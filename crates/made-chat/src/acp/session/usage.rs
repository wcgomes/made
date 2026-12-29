//! Account quota queries are independent of prompts and bounded by `Beside`.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{Event, OptionKind, ProviderUsage};

use super::{Ours, Phase, Session};
use crate::acp::beside;

/// A finished answer can request a refresh, but consecutive reads should
/// never start more often than this, even if the first one failed.
const MIN_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Usage {
    model: Option<String>,
    scope: u64,
    running: bool,
    after: Option<Instant>,
    due: Option<Instant>,
    shown: Option<ProviderUsage>,
}

impl Usage {
    /// Wait only when an opening, model change or finished turn requested a read.
    pub(super) fn wait(&self) -> Option<Instant> {
        self.due.filter(|_| !self.running)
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
        if self.start.usage_enabled && applicable {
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
        self.usage.due = None;
        self.usage.after = Some(now + MIN_INTERVAL);
        self.usage.running = true;
        self.sent += 1;
        self.ours.insert(self.sent, Ours::Usage(self.usage.scope));
        self.beside.usage(self.sent, self.agent.usage_no_update());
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
}
