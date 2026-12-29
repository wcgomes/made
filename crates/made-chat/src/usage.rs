//! Display metadata about the billing that applies to a conversation.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderUsage {
    pub provider: String,
    pub plan: Option<String>,
    pub windows: Vec<UsageWindow>,
    pub balance: Option<UsageBalance>,
    pub billing: Option<UsageBilling>,
    pub fallback_enabled: Option<bool>,
    pub triggered_windows: Vec<String>,
    pub stale: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub id: String,
    pub label: String,
    pub duration_minutes: Option<u64>,
    pub resets_at: Option<u64>,
    pub remaining_percent: Option<f64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageBalance {
    pub amount: String,
    pub unit: String,
    pub kind: UsageBilling,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageBilling {
    Subscription,
    ExtraCredits,
    Api,
    ApiCredits,
    MeteredApi,
}

impl fmt::Debug for ProviderUsage {
    fn fmt(&self, at: &mut fmt::Formatter<'_>) -> fmt::Result {
        at.debug_struct("ProviderUsage")
            .field("windows", &self.windows.len())
            .field("has_balance", &self.balance.is_some())
            .field("billing", &self.billing)
            .field("stale", &self.stale)
            .finish_non_exhaustive()
    }
}
