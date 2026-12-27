//! Monthly API spend-limit configuration (`[[spend_limits]]` in `topology.toml`).
//!
//! Each entry configures one shared monthly USD budget bucket (for example `"gemini"`), a reset
//! day of the month (`1..=31`, clamped to shorter months in the operator's timezone), and an
//! optional safety multiplier for conservative estimation.

use std::collections::HashSet;

use liberado_common::{Error, Result};
use serde::{Deserialize, Serialize};

fn default_reset_day() -> u8 {
    1
}

fn default_safety_multiplier() -> f64 {
    1.0
}

/// One monthly API spend cap configured under `[[spend_limits]]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpendLimitConfig {
    /// Shared budget bucket name (case-insensitive), e.g. `"gemini"` or `"openrouter"`.
    /// A `"gemini"` bucket applies to all Gemini calls (LLM providers using Gemini,
    /// `gemini_decisions` tool surfacing, and free-router's `gemini` adapter).
    pub provider: String,
    /// Hard monthly cutoff in USD (must be finite and > 0). Once spend reaches or exceeds this
    /// value, outbound requests to the bucket are blocked until the next reset day.
    pub monthly_limit_usd: f64,
    /// Day of the month (`1..=31`) when the monthly spend counter resets at 00:00 local time.
    /// Clamped to the last day of shorter months (e.g. `31` resets on Feb 28/29).
    #[serde(default = "default_reset_day")]
    pub reset_day: u8,
    /// Optional multiplier applied to computed token cost (default `1.0`; e.g. `1.05` adds a 5%
    /// safety margin). Must be finite and `>= 1.0`.
    #[serde(default = "default_safety_multiplier")]
    pub safety_multiplier: f64,
}

/// Validate all `[[spend_limits]]` entries fail-fast at config load time.
pub(super) fn validate_spend_limits(limits: &[SpendLimitConfig]) -> Result<()> {
    let mut seen = HashSet::new();
    for (idx, entry) in limits.iter().enumerate() {
        let name = entry.provider.trim().to_ascii_lowercase();
        if name.is_empty() {
            return Err(Error::Config(format!(
                "spend_limits[{idx}].provider must not be empty"
            )));
        }
        if !seen.insert(name.clone()) {
            return Err(Error::Config(format!(
                "duplicate spend_limits entry for provider '{name}'"
            )));
        }
        if !entry.monthly_limit_usd.is_finite() || entry.monthly_limit_usd <= 0.0 {
            return Err(Error::Config(format!(
                "spend_limits[{idx}] ('{name}'): monthly_limit_usd must be finite and > 0, got {}",
                entry.monthly_limit_usd
            )));
        }
        if !(1..=31).contains(&entry.reset_day) {
            return Err(Error::Config(format!(
                "spend_limits[{idx}] ('{name}'): reset_day must be in 1..=31, got {}",
                entry.reset_day
            )));
        }
        if !entry.safety_multiplier.is_finite() || entry.safety_multiplier < 1.0 {
            return Err(Error::Config(format!(
                "spend_limits[{idx}] ('{name}'): safety_multiplier must be finite and >= 1.0, got {}",
                entry.safety_multiplier
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> SpendLimitConfig {
        SpendLimitConfig {
            provider: "gemini".into(),
            monthly_limit_usd: 9.50,
            reset_day: 25,
            safety_multiplier: 1.0,
        }
    }

    #[test]
    fn valid_spend_limit_passes_and_parses_defaults() {
        assert!(validate_spend_limits(&[valid()]).is_ok());
        let parsed: SpendLimitConfig =
            toml::from_str("provider = \"gemini\"\nmonthly_limit_usd = 9.50\n").unwrap();
        assert_eq!(parsed.reset_day, 1);
        assert_eq!(parsed.safety_multiplier, 1.0);
    }

    #[test]
    fn rejects_blank_duplicate_zero_limit_and_out_of_range_reset_day() {
        let mut blank = valid();
        blank.provider = "  ".into();
        assert!(validate_spend_limits(&[blank]).is_err());

        let mut dup = valid();
        dup.provider = "GEMINI".into();
        assert!(validate_spend_limits(&[valid(), dup]).is_err());

        let mut zero = valid();
        zero.monthly_limit_usd = 0.0;
        assert!(validate_spend_limits(&[zero]).is_err());

        let mut bad_day = valid();
        bad_day.reset_day = 0;
        assert!(validate_spend_limits(&[bad_day]).is_err());

        let mut day32 = valid();
        day32.reset_day = 32;
        assert!(validate_spend_limits(&[day32]).is_err());

        let mut bad_mult = valid();
        bad_mult.safety_multiplier = 0.5;
        assert!(validate_spend_limits(&[bad_mult]).is_err());
    }
}
