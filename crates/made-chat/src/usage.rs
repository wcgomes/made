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

/// Whether an API address leads to the provider's own `host`.
pub(crate) fn is_host(address: &str, host: &str) -> bool {
    let address = address.trim().to_ascii_lowercase();
    let Some(rest) = address.strip_prefix("https://") else {
        return false;
    };
    let named = rest.split(['/', '?', '#']).next().unwrap_or_default();
    named.strip_suffix(":443").unwrap_or(named) == host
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_providers_own_host_is_taken_for_it() {
        for (address, expected) in [
            ("https://api.example.com", true),
            ("https://API.example.com:443/v1/", true),
            ("http://api.example.com", false),
            ("https://api.example.com:8443", false),
            ("https://api.example.com.proxy.invalid", false),
            ("https://api.example.com@proxy.invalid/", false),
            ("https://proxy.invalid/api.example.com", false),
            ("api.example.com", false),
            ("", false),
        ] {
            assert_eq!(is_host(address, "api.example.com"), expected, "{address}");
        }
    }
}
