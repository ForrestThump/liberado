//! Token pricing catalog for real-time spend limits.
//!
//! Built-in Gemini paid-tier rates come from Google AI Studio's published pricing table
//! (`https://aistudio.google.com/docs/pricing`, checked 2026-12-26). Any `[[models]]` `prices`
//! entry declared in `topology.toml` overrides the built-in rate for that model.
//!
//! Models that appear in neither the override table nor the built-in catalog return `None` so
//! spend-capped buckets fail closed rather than silently treating an unknown paid model as `$0`.

use std::collections::HashMap;

use liberado_common::ModelTokenPrices;

/// Prompt length threshold (tokens) where Gemini Pro paid-tier rates step up.
const LONG_CONTEXT_THRESHOLD: u32 = 200_000;

/// Per-million USD token rates for a single model, with optional long-context step-up.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BuiltinRates {
    input_per_m: f64,
    cached_input_per_m: f64,
    output_per_m: f64,
    long_input_per_m: Option<f64>,
    long_cached_input_per_m: Option<f64>,
    long_output_per_m: Option<f64>,
}

impl BuiltinRates {
    const fn flat(input_per_m: f64, cached_input_per_m: f64, output_per_m: f64) -> Self {
        Self {
            input_per_m,
            cached_input_per_m,
            output_per_m,
            long_input_per_m: None,
            long_cached_input_per_m: None,
            long_output_per_m: None,
        }
    }

    const fn tiered(
        input_per_m: f64,
        cached_input_per_m: f64,
        output_per_m: f64,
        long_input_per_m: f64,
        long_cached_input_per_m: f64,
        long_output_per_m: f64,
    ) -> Self {
        Self {
            input_per_m,
            cached_input_per_m,
            output_per_m,
            long_input_per_m: Some(long_input_per_m),
            long_cached_input_per_m: Some(long_cached_input_per_m),
            long_output_per_m: Some(long_output_per_m),
        }
    }

    fn cost_usd(
        self,
        prompt_tokens: u32,
        cached_prompt_tokens: u32,
        completion_tokens: u32,
    ) -> f64 {
        let long = prompt_tokens > LONG_CONTEXT_THRESHOLD;
        let in_rate = if long {
            self.long_input_per_m.unwrap_or(self.input_per_m)
        } else {
            self.input_per_m
        };
        let cache_rate = if long {
            self.long_cached_input_per_m
                .unwrap_or(self.cached_input_per_m)
        } else {
            self.cached_input_per_m
        };
        let out_rate = if long {
            self.long_output_per_m.unwrap_or(self.output_per_m)
        } else {
            self.output_per_m
        };
        let cached = cached_prompt_tokens.min(prompt_tokens);
        let uncached = prompt_tokens.saturating_sub(cached);
        (f64::from(uncached) * in_rate
            + f64::from(cached) * cache_rate
            + f64::from(completion_tokens) * out_rate)
            / 1_000_000.0
    }
}

/// Normalize a model slug by lowercasing, trimming, and stripping common vendor prefixes
/// (`gemini/`, `google/`, `models/`).
pub fn normalize_model_id(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    loop {
        if let Some(rest) = s.strip_prefix("gemini/") {
            s = rest.to_string();
        } else if let Some(rest) = s.strip_prefix("google/") {
            s = rest.to_string();
        } else if let Some(rest) = s.strip_prefix("models/") {
            s = rest.to_string();
        } else {
            break;
        }
    }
    s
}

/// Built-in Gemini API standard paid-tier rates (USD / 1M tokens) from
/// `https://aistudio.google.com/docs/pricing` (checked 2026-12-26).
fn builtin_gemini_rates(normalized: &str) -> Option<BuiltinRates> {
    if normalized.starts_with("gemini-decision-2") {
        // Single-pass classifier: $0.10 / 1M input, $0.00 output (0 output tokens).
        return Some(BuiltinRates::flat(0.10, 0.01, 0.0));
    }
    if normalized.starts_with("gemini-2.0-flash-lite") {
        return Some(BuiltinRates::flat(0.075, 0.01875, 0.30));
    }
    if normalized.starts_with("gemini-2.0-flash") {
        return Some(BuiltinRates::flat(0.10, 0.025, 0.40));
    }
    if normalized.starts_with("gemini-2.5-flash-lite") {
        return Some(BuiltinRates::flat(0.10, 0.01, 0.40));
    }
    if normalized.starts_with("gemini-2.5-flash") {
        return Some(BuiltinRates::flat(0.30, 0.03, 2.50));
    }
    if normalized.starts_with("gemini-2.5-pro") {
        return Some(BuiltinRates::tiered(1.25, 0.125, 10.00, 2.50, 0.25, 15.00));
    }
    if normalized.starts_with("gemini-3") && normalized.contains("flash")
        || normalized.starts_with("gemini-4") && normalized.contains("flash")
    {
        // Standard Flash rate (conservative over intro rate so spend caps never undercount).
        return Some(BuiltinRates::flat(1.50, 0.15, 7.50));
    }
    if normalized.starts_with("gemini-3") && normalized.contains("pro")
        || normalized.starts_with("gemini-4") && normalized.contains("pro")
    {
        return Some(BuiltinRates::tiered(2.00, 0.20, 12.00, 3.50, 0.35, 21.00));
    }
    if normalized.starts_with("gemma-") {
        return Some(BuiltinRates::flat(0.0, 0.0, 0.0));
    }
    None
}

/// Pricing lookup combining user `[[models]]` overrides with the built-in Gemini catalog.
#[derive(Debug, Clone, Default)]
pub struct PricingCatalog {
    overrides: HashMap<String, ModelTokenPrices>,
}

impl PricingCatalog {
    /// Build a catalog from normalized `[[models]]` price overrides.
    ///
    /// Overrides must specify both `input` and `output` rates so a partial entry cannot
    /// accidentally zero-out output billing on a spend-capped provider.
    pub fn from_overrides(overrides: HashMap<String, ModelTokenPrices>) -> Self {
        let mut normalized = HashMap::with_capacity(overrides.len());
        for (name, prices) in overrides {
            if prices.input.is_some() && prices.output.is_some() {
                normalized.insert(normalize_model_id(&name), prices);
            }
        }
        Self {
            overrides: normalized,
        }
    }

    /// True if `model` has pricing (either user-configured or built-in).
    pub fn is_priced(&self, model: &str) -> bool {
        let key = normalize_model_id(model);
        self.overrides.contains_key(&key) || builtin_gemini_rates(&key).is_some()
    }

    /// Compute estimated USD cost for one call, or `None` if `model` is unpriced.
    pub fn cost_usd(
        &self,
        model: &str,
        prompt_tokens: u32,
        cached_prompt_tokens: u32,
        completion_tokens: u32,
    ) -> Option<f64> {
        let key = normalize_model_id(model);
        if let Some(rates) = self.overrides.get(&key) {
            return price_from_override(
                rates,
                prompt_tokens,
                cached_prompt_tokens,
                completion_tokens,
            );
        }
        builtin_gemini_rates(&key)
            .map(|r| r.cost_usd(prompt_tokens, cached_prompt_tokens, completion_tokens))
    }
}

fn price_from_override(
    rates: &ModelTokenPrices,
    prompt_tokens: u32,
    cached_prompt_tokens: u32,
    completion_tokens: u32,
) -> Option<f64> {
    let cached = cached_prompt_tokens.min(prompt_tokens);
    let uncached = prompt_tokens.saturating_sub(cached);
    let cached_rate = rates.cached_input.or(rates.input);
    if (uncached > 0 && rates.input.is_none())
        || (cached > 0 && cached_rate.is_none())
        || (completion_tokens > 0 && rates.output.is_none())
    {
        return None;
    }
    Some(
        (f64::from(uncached) * rates.input.unwrap_or(0.0)
            + f64::from(cached) * cached_rate.unwrap_or(0.0)
            + f64::from(completion_tokens) * rates.output.unwrap_or(0.0))
            / 1_000_000.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_vendor_prefixes() {
        assert_eq!(
            normalize_model_id("gemini/gemini-2.5-flash"),
            "gemini-2.5-flash"
        );
        assert_eq!(
            normalize_model_id("models/gemini-decision-2"),
            "gemini-decision-2"
        );
        assert_eq!(
            normalize_model_id("Google/Gemini-2.5-Pro"),
            "gemini-2.5-pro"
        );
    }

    #[test]
    fn built_in_gemini_rates_price_decision_flash_and_tiered_pro() {
        let cat = PricingCatalog::default();
        // gemini-decision-2: 1M input = $0.10, output = $0.00
        let d2 = cat.cost_usd("gemini-decision-2", 1_000_000, 0, 0).unwrap();
        assert!((d2 - 0.10).abs() < 1e-9);

        // gemini-2.5-flash: 500k uncached ($0.15) + 500k cached ($0.015) + 100k out ($0.25) = $0.415
        let f25 = cat
            .cost_usd("gemini/gemini-2.5-flash", 1_000_000, 500_000, 100_000)
            .unwrap();
        assert!((f25 - 0.415).abs() < 1e-9);

        // gemini-2.5-pro <= 200k vs > 200k
        let p_short = cat.cost_usd("gemini-2.5-pro", 100_000, 0, 10_000).unwrap();
        assert!((p_short - (0.125 + 0.10)).abs() < 1e-9);
        let p_long = cat.cost_usd("gemini-2.5-pro", 300_000, 0, 10_000).unwrap();
        assert!((p_long - (0.75 + 0.15)).abs() < 1e-9);

        // Unknown model is unpriced (fail closed).
        assert!(!cat.is_priced("mystery-model-99"));
        assert_eq!(cat.cost_usd("mystery-model-99", 1000, 0, 1000), None);
    }

    #[test]
    fn user_override_takes_precedence_over_builtin() {
        let mut overrides = HashMap::new();
        overrides.insert(
            "gemini-decision-2".into(),
            ModelTokenPrices {
                input: Some(0.25),
                output: Some(0.0),
                cached_input: Some(0.05),
            },
        );
        let cat = PricingCatalog::from_overrides(overrides);
        let cost = cat.cost_usd("gemini-decision-2", 1_000_000, 0, 0).unwrap();
        assert!((cost - 0.25).abs() < 1e-9);

        // Partial override (missing output rate) is ignored so unknown models still fail closed.
        let mut partial = HashMap::new();
        partial.insert(
            "custom-incomplete".into(),
            ModelTokenPrices {
                input: Some(0.50),
                output: None,
                cached_input: None,
            },
        );
        let partial_cat = PricingCatalog::from_overrides(partial);
        assert!(!partial_cat.is_priced("custom-incomplete"));
    }
}
