//! Construct the shared [`SpendGuard`] from [`Config`] and wrap providers with it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use liberado_config::{Config, ProviderProfile};
use liberado_provider::{
    PricingCatalog, Provider, SpendBucketRule, SpendGuard, SpendLimitedProvider, spend_ledger_path,
};

/// Build one shared [`SpendGuard`] from `config.topology.spend_limits`, user `[[models]]` rates,
/// the operator timezone, and `<data_dir>/spend/events.jsonl`.
pub fn build_spend_guard(config: &Config, data_dir: &Path) -> Arc<SpendGuard> {
    let rules: Vec<SpendBucketRule> = config
        .topology
        .spend_limits
        .iter()
        .map(|entry| SpendBucketRule {
            bucket: entry.provider.clone(),
            monthly_limit_usd: entry.monthly_limit_usd,
            reset_day: entry.reset_day,
            safety_multiplier: entry.safety_multiplier,
        })
        .collect();
    let overrides: HashMap<String, liberado_common::ModelTokenPrices> = config
        .topology
        .models
        .iter()
        .filter(|m| m.prices.is_priced())
        .map(|m| (m.name.clone(), m.prices.clone()))
        .collect();
    let user_tz = config
        .topology
        .user_timezone()
        .unwrap_or_else(|_| liberado_common::UserTimezone::default_zone());
    let tz = jiff::tz::TimeZone::get(user_tz.iana_name()).unwrap_or(jiff::tz::TimeZone::UTC);
    let ledger = if rules.is_empty() {
        None
    } else {
        Some(spend_ledger_path(data_dir))
    };
    let guard = Arc::new(SpendGuard::new(
        rules,
        PricingCatalog::from_overrides(overrides),
        tz,
        ledger,
    ));
    for status in guard.statuses() {
        tracing::info!(
            provider = %status.provider,
            spent_usd = status.spent_usd,
            limit_usd = status.limit_usd,
            reset_day = status.reset_day,
            next_reset = %status.next_reset,
            blocked = status.blocked,
            "API spend limit active"
        );
    }
    guard
}

/// Wrap an OpenAI-compatible provider with [`SpendLimitedProvider`] when `guard` carries a
/// matching bucket for `profile`.
pub(crate) fn wrap_openai_provider(
    provider: Arc<dyn Provider>,
    profile: &ProviderProfile,
    guard: Option<&Arc<SpendGuard>>,
) -> Arc<dyn Provider> {
    let Some(guard) = guard else {
        return provider;
    };
    let Some(bucket) =
        guard.bucket_for_provider(&profile.name, &profile.base_url, &profile.api_key_env)
    else {
        return provider;
    };
    Arc::new(SpendLimitedProvider::new(
        provider,
        bucket,
        Arc::clone(guard),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use liberado_config::SpendLimitConfig;

    #[test]
    fn builds_shared_guard_from_topology_spend_limits() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.topology.spend_limits.push(SpendLimitConfig {
            provider: "gemini".into(),
            monthly_limit_usd: 9.50,
            reset_day: 25,
            safety_multiplier: 1.0,
        });
        let guard = build_spend_guard(&config, dir.path());
        assert!(guard.is_enabled());
        assert!(guard.has_bucket("gemini"));
        let statuses = guard.statuses();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].limit_usd, 9.50);
        assert_eq!(statuses[0].reset_day, 25);
    }
}
