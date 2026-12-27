//! Shared monthly API spend-limit guard and durable JSONL ledger.
//!
//! Tracks real-time estimated USD spend per configured bucket (e.g. `"gemini"`) across all
//! outbound call sites (LLM providers, Gemini Decision 2 tool surfacing, and free-router's
//! `gemini` upstream). Persists each metered call to `<data_dir>/spend/events.jsonl` so restarts
//! preserve the current cycle's total, and resets automatically on the configured `reset_day`
//! in the operator's timezone.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::error::{ProviderError, ProviderResult};
use crate::provider::{CompletionStream, Provider};
use crate::spend_pricing::PricingCatalog;
use crate::types::{CompletionRequest, CompletionResponse, StreamItem};

/// Default path for the append-only spend ledger under `data_dir`.
pub fn spend_ledger_path(data_dir: &Path) -> PathBuf {
    data_dir.join("spend").join("events.jsonl")
}

/// One bucket rule passed into [`SpendGuard`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpendBucketRule {
    pub bucket: String,
    pub monthly_limit_usd: f64,
    pub reset_day: u8,
    pub safety_multiplier: f64,
}

/// Active billing cycle window `[start_ms, next_reset_ms)` for a bucket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleWindow {
    pub start_ms: i64,
    pub next_reset_ms: i64,
    pub start_date: String,
    pub next_reset_date: String,
}

/// Public spend snapshot for one configured bucket (exposed by `/api/spend`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpendBucketStatus {
    pub provider: String,
    pub spent_usd: f64,
    pub limit_usd: f64,
    pub remaining_usd: f64,
    pub reset_day: u8,
    pub cycle_start: String,
    pub next_reset: String,
    pub blocked: bool,
}

/// One durable JSONL line written to `<data_dir>/spend/events.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpendRecord {
    pub ts_ms: i64,
    pub bucket: String,
    pub model: String,
    pub prompt_tokens: u32,
    pub cached_prompt_tokens: u32,
    pub completion_tokens: u32,
    pub cost_usd: f64,
}

/// Why an outbound call was refused before touching the network.
#[derive(Debug, Clone, PartialEq)]
pub enum SpendBlocked {
    LimitExceeded {
        bucket: String,
        spent_usd: f64,
        limit_usd: f64,
        reset_at: String,
    },
    UnpricedModel {
        bucket: String,
        model: String,
    },
}

impl std::fmt::Display for SpendBlocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LimitExceeded {
                bucket,
                spent_usd,
                limit_usd,
                reset_at,
            } => write!(
                f,
                "provider '{bucket}' hit its monthly spend limit (${spent_usd:.2} / ${limit_usd:.2}); resets on {reset_at}"
            ),
            Self::UnpricedModel { bucket, model } => write!(
                f,
                "provider '{bucket}' has a spend limit but model '{model}' has no pricing rates; add [[models]] rates in topology.toml"
            ),
        }
    }
}

#[derive(Debug, Clone)]
struct BucketState {
    rule: SpendBucketRule,
    window: CycleWindow,
    spent_usd: f64,
    warned_80: bool,
    warned_100: bool,
}

/// Compute the `[start, next_reset)` billing cycle containing `now` in `tz` for `reset_day` (`1..=31`).
pub fn cycle_window_for(now: Timestamp, tz: &TimeZone, reset_day: u8) -> CycleWindow {
    let reset_day = reset_day.clamp(1, 31);
    let local_date = now.to_zoned(tz.clone()).date();
    let this_month_reset = clamped_date(local_date.year(), local_date.month(), reset_day);

    let (start_date, next_date) = if local_date >= this_month_reset {
        let (ny, nm) = next_year_month(local_date.year(), local_date.month());
        (this_month_reset, clamped_date(ny, nm, reset_day))
    } else {
        let (py, pm) = prev_year_month(local_date.year(), local_date.month());
        (clamped_date(py, pm, reset_day), this_month_reset)
    };

    CycleWindow {
        start_ms: local_midnight_ms(start_date, tz),
        next_reset_ms: local_midnight_ms(next_date, tz),
        start_date: start_date.to_string(),
        next_reset_date: next_date.to_string(),
    }
}

fn clamped_date(year: i16, month: i8, day: u8) -> Date {
    let first = Date::new(year, month, 1).unwrap_or(Date::MIN);
    let max_day = first.days_in_month();
    let clamped = (day as i8).min(max_day).max(1);
    Date::new(year, month, clamped).unwrap_or(first)
}

fn next_year_month(year: i16, month: i8) -> (i16, i8) {
    if month >= 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    }
}

fn prev_year_month(year: i16, month: i8) -> (i16, i8) {
    if month <= 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    }
}

fn local_midnight_ms(date: Date, tz: &TimeZone) -> i64 {
    date.at(0, 0, 0, 0)
        .to_zoned(tz.clone())
        .map(|z| z.timestamp().as_millisecond())
        .unwrap_or(0)
}

/// Thread-safe, restart-durable spend guard shared across every provider and surfacer.
pub struct SpendGuard {
    pricing: PricingCatalog,
    tz: TimeZone,
    ledger_path: Option<PathBuf>,
    buckets: Mutex<HashMap<String, BucketState>>,
}

impl SpendGuard {
    /// Construct a spend guard, replaying any existing ledger records for each active cycle.
    pub fn new(
        rules: Vec<SpendBucketRule>,
        pricing: PricingCatalog,
        tz: TimeZone,
        ledger_path: Option<PathBuf>,
    ) -> Self {
        Self::new_at(rules, pricing, tz, ledger_path, Timestamp::now())
    }

    /// Construct a spend guard using UTC for cycle boundaries (handy for tests and UTC hosts).
    pub fn new_utc(
        rules: Vec<SpendBucketRule>,
        pricing: PricingCatalog,
        ledger_path: Option<PathBuf>,
    ) -> Self {
        Self::new(rules, pricing, TimeZone::UTC, ledger_path)
    }

    pub fn new_at(
        rules: Vec<SpendBucketRule>,
        pricing: PricingCatalog,
        tz: TimeZone,
        ledger_path: Option<PathBuf>,
        now: Timestamp,
    ) -> Self {
        let mut buckets = HashMap::new();
        for mut rule in rules {
            let key = rule.bucket.trim().to_ascii_lowercase();
            rule.bucket = key.clone();
            let window = cycle_window_for(now, &tz, rule.reset_day);
            buckets.insert(
                key,
                BucketState {
                    rule,
                    window,
                    spent_usd: 0.0,
                    warned_80: false,
                    warned_100: false,
                },
            );
        }
        if let Some(path) = ledger_path.as_deref() {
            replay_ledger(path, &mut buckets);
        }
        Self {
            pricing,
            tz,
            ledger_path,
            buckets: Mutex::new(buckets),
        }
    }

    /// True when at least one spend limit rule is configured.
    pub fn is_enabled(&self) -> bool {
        !self
            .buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// True if a spend bucket with `bucket` (case-insensitive) is configured.
    pub fn has_bucket(&self, bucket: &str) -> bool {
        let key = bucket.trim().to_ascii_lowercase();
        self.buckets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&key)
    }

    /// Resolve which configured spend bucket applies to a provider profile (by name, Google
    /// Generative Language endpoint, or `GEMINI_API_KEY`).
    pub fn bucket_for_provider(
        &self,
        provider_name: &str,
        base_url: &str,
        api_key_env: &str,
    ) -> Option<String> {
        let guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let direct = provider_name.trim().to_ascii_lowercase();
        if guard.contains_key(&direct) {
            return Some(direct);
        }
        let is_gemini = base_url
            .to_ascii_lowercase()
            .contains("generativelanguage.googleapis.com")
            || api_key_env.eq_ignore_ascii_case("GEMINI_API_KEY");
        if is_gemini && guard.contains_key("gemini") {
            return Some("gemini".to_string());
        }
        None
    }

    /// Check whether `bucket` may send a request for `model` right now.
    pub fn check_allowed(&self, bucket: &str, model: &str) -> Result<(), SpendBlocked> {
        self.check_allowed_at(bucket, model, Timestamp::now())
    }

    pub fn check_allowed_at(
        &self,
        bucket: &str,
        model: &str,
        now: Timestamp,
    ) -> Result<(), SpendBlocked> {
        let key = bucket.trim().to_ascii_lowercase();
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get_mut(&key) else {
            return Ok(());
        };
        roll_window_if_needed(state, now, &self.tz);
        if !self.pricing.is_priced(model) {
            return Err(SpendBlocked::UnpricedModel {
                bucket: state.rule.bucket.clone(),
                model: model.to_string(),
            });
        }
        if state.spent_usd >= state.rule.monthly_limit_usd {
            return Err(SpendBlocked::LimitExceeded {
                bucket: state.rule.bucket.clone(),
                spent_usd: state.spent_usd,
                limit_usd: state.rule.monthly_limit_usd,
                reset_at: state.window.next_reset_date.clone(),
            });
        }
        Ok(())
    }

    /// Record completed token usage against `bucket` and append to the durable ledger.
    /// Returns the USD cost added to the cycle total.
    pub fn record_usage(
        &self,
        bucket: &str,
        model: &str,
        prompt_tokens: u32,
        cached_prompt_tokens: u32,
        completion_tokens: u32,
    ) -> f64 {
        self.record_usage_at(
            bucket,
            model,
            prompt_tokens,
            cached_prompt_tokens,
            completion_tokens,
            Timestamp::now(),
        )
    }

    pub fn record_usage_at(
        &self,
        bucket: &str,
        model: &str,
        prompt_tokens: u32,
        cached_prompt_tokens: u32,
        completion_tokens: u32,
        now: Timestamp,
    ) -> f64 {
        let key = bucket.trim().to_ascii_lowercase();
        let raw_cost = self
            .pricing
            .cost_usd(
                model,
                prompt_tokens,
                cached_prompt_tokens,
                completion_tokens,
            )
            .unwrap_or(0.0);

        let record = {
            let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
            let Some(state) = guard.get_mut(&key) else {
                return 0.0;
            };
            roll_window_if_needed(state, now, &self.tz);
            let cost_usd = raw_cost * state.rule.safety_multiplier;
            state.spent_usd += cost_usd;
            log_threshold_crossings(state);
            SpendRecord {
                ts_ms: now.as_millisecond(),
                bucket: state.rule.bucket.clone(),
                model: model.to_string(),
                prompt_tokens,
                cached_prompt_tokens,
                completion_tokens,
                cost_usd,
            }
        };

        if let Some(path) = self.ledger_path.as_deref() {
            append_ledger_record(path, &record);
        }
        record.cost_usd
    }

    /// Snapshot every configured spend bucket's live cycle status.
    pub fn statuses(&self) -> Vec<SpendBucketStatus> {
        self.statuses_at(Timestamp::now())
    }

    pub fn statuses_at(&self, now: Timestamp) -> Vec<SpendBucketStatus> {
        let mut guard = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<SpendBucketStatus> = guard
            .values_mut()
            .map(|state| {
                roll_window_if_needed(state, now, &self.tz);
                let remaining = (state.rule.monthly_limit_usd - state.spent_usd).max(0.0);
                SpendBucketStatus {
                    provider: state.rule.bucket.clone(),
                    spent_usd: round_cents_4(state.spent_usd),
                    limit_usd: state.rule.monthly_limit_usd,
                    remaining_usd: round_cents_4(remaining),
                    reset_day: state.rule.reset_day,
                    cycle_start: state.window.start_date.clone(),
                    next_reset: state.window.next_reset_date.clone(),
                    blocked: state.spent_usd >= state.rule.monthly_limit_usd,
                }
            })
            .collect();
        out.sort_by(|a, b| a.provider.cmp(&b.provider));
        out
    }
}

fn round_cents_4(usd: f64) -> f64 {
    (usd * 10_000.0).round() / 10_000.0
}

fn roll_window_if_needed(state: &mut BucketState, now: Timestamp, tz: &TimeZone) {
    let now_ms = now.as_millisecond();
    if now_ms >= state.window.next_reset_ms || now_ms < state.window.start_ms {
        state.window = cycle_window_for(now, tz, state.rule.reset_day);
        state.spent_usd = 0.0;
        state.warned_80 = false;
        state.warned_100 = false;
    }
}

fn log_threshold_crossings(state: &mut BucketState) {
    let pct = state.spent_usd / state.rule.monthly_limit_usd;
    if !state.warned_100 && state.spent_usd >= state.rule.monthly_limit_usd {
        state.warned_100 = true;
        state.warned_80 = true;
        tracing::warn!(
            bucket = %state.rule.bucket,
            spent_usd = state.spent_usd,
            limit_usd = state.rule.monthly_limit_usd,
            next_reset = %state.window.next_reset_date,
            "API spend limit reached; further calls to this provider are blocked until reset"
        );
    } else if !state.warned_80 && pct >= 0.80 {
        state.warned_80 = true;
        tracing::warn!(
            bucket = %state.rule.bucket,
            spent_usd = state.spent_usd,
            limit_usd = state.rule.monthly_limit_usd,
            next_reset = %state.window.next_reset_date,
            "API spend reached 80% of monthly limit"
        );
    }
}

fn replay_ledger(path: &Path, buckets: &mut HashMap<String, BucketState>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<SpendRecord>(trimmed) else {
            continue;
        };
        if let Some(state) = buckets.get_mut(&rec.bucket)
            && rec.ts_ms >= state.window.start_ms
            && rec.ts_ms < state.window.next_reset_ms
            && rec.cost_usd.is_finite()
            && rec.cost_usd >= 0.0
        {
            state.spent_usd += rec.cost_usd;
        }
    }
}

fn append_ledger_record(path: &Path, record: &SpendRecord) {
    if let Some(parent) = path.parent()
        && let Err(error) = fs::create_dir_all(parent)
    {
        tracing::warn!(%error, path = %path.display(), "spend ledger: failed to create directory");
        return;
    }
    let Ok(mut line) = serde_json::to_string(record) else {
        return;
    };
    line.push('\n');
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(mut file) => {
            if let Err(error) = file.write_all(line.as_bytes()) {
                tracing::warn!(%error, path = %path.display(), "spend ledger: write failed");
            }
        }
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "spend ledger: open failed");
        }
    }
}

/// Conservative fallback token estimate (~4 UTF-8 bytes/token) when a backend omits `usage`.
pub fn estimate_request_tokens(request: &CompletionRequest) -> u32 {
    let bytes: usize = request
        .messages
        .iter()
        .map(|m| m.content.len() + 16)
        .sum::<usize>()
        + request
            .tools
            .iter()
            .map(|t| t.name.len() + t.description.len() + 32)
            .sum::<usize>();
    ((bytes / 4).max(1)).min(u32::MAX as usize) as u32
}

fn estimate_response_tokens(response: &CompletionResponse) -> u32 {
    let bytes = response.content.as_deref().map_or(0, str::len)
        + response.reasoning.as_deref().map_or(0, str::len)
        + response
            .tool_calls
            .iter()
            .map(|tc| tc.name.len() + tc.arguments.to_string().len())
            .sum::<usize>();
    ((bytes / 4).max(1)).min(u32::MAX as usize) as u32
}

/// [`Provider`] wrapper enforcing a shared [`SpendGuard`] before every LLM call and recording
/// token spend on completion (both buffered and streaming).
pub struct SpendLimitedProvider {
    inner: Arc<dyn Provider>,
    bucket: String,
    guard: Arc<SpendGuard>,
}

impl SpendLimitedProvider {
    pub fn new(
        inner: Arc<dyn Provider>,
        bucket: impl Into<String>,
        guard: Arc<SpendGuard>,
    ) -> Self {
        Self {
            inner,
            bucket: bucket.into(),
            guard,
        }
    }

    fn effective_model(&self, request: &CompletionRequest) -> String {
        request
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.inner.model())
    }
}

#[async_trait]
impl Provider for SpendLimitedProvider {
    fn model(&self) -> String {
        self.inner.model()
    }

    fn set_model(&self, model: String) {
        self.inner.set_model(model);
    }

    async fn list_models(&self) -> ProviderResult<Vec<String>> {
        self.inner.list_models().await
    }

    async fn complete(&self, request: CompletionRequest) -> ProviderResult<CompletionResponse> {
        let model = self.effective_model(&request);
        self.guard
            .check_allowed(&self.bucket, &model)
            .map_err(|blocked| ProviderError::SpendLimitExceeded(blocked.to_string()))?;
        let fallback_in = estimate_request_tokens(&request);
        let resp = self.inner.complete(request).await?;
        record_response_usage(&self.guard, &self.bucket, &model, fallback_in, &resp);
        Ok(resp)
    }

    async fn complete_stream(
        &self,
        request: CompletionRequest,
    ) -> ProviderResult<CompletionStream> {
        let model = self.effective_model(&request);
        self.guard
            .check_allowed(&self.bucket, &model)
            .map_err(|blocked| ProviderError::SpendLimitExceeded(blocked.to_string()))?;
        let fallback_in = estimate_request_tokens(&request);
        let inner = self.inner.complete_stream(request).await?;
        let guard = Arc::clone(&self.guard);
        let bucket = self.bucket.clone();
        let mut recorded = false;
        let mapped = inner.map(move |item| {
            if let Ok(StreamItem::Done(resp)) = &item
                && !recorded
            {
                recorded = true;
                record_response_usage(&guard, &bucket, &model, fallback_in, resp);
            }
            item
        });
        Ok(Box::pin(mapped))
    }
}

fn record_response_usage(
    guard: &SpendGuard,
    bucket: &str,
    model: &str,
    fallback_in: u32,
    resp: &CompletionResponse,
) {
    let (prompt, cached, completion) = match resp.usage {
        Some(u) => (
            u.prompt_tokens,
            u.cached_prompt_tokens.unwrap_or(0),
            u.completion_tokens,
        ),
        None => (fallback_in, 0, estimate_response_tokens(resp)),
    };
    guard.record_usage(bucket, model, prompt, cached, completion);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MockProvider;
    use crate::types::{Message, Usage};

    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    fn ts(iso: &str) -> Timestamp {
        iso.parse().expect("valid timestamp")
    }

    fn gemini_rule(limit: f64, reset_day: u8) -> SpendBucketRule {
        SpendBucketRule {
            bucket: "gemini".into(),
            monthly_limit_usd: limit,
            reset_day,
            safety_multiplier: 1.0,
        }
    }

    #[test]
    fn cycle_window_handles_reset_day_25_and_short_months() {
        // Dec 26 with reset_day=25 -> [2026-12-25, 2027-01-25)
        let w1 = cycle_window_for(ts("2026-12-26T18:00:00Z"), &utc(), 25);
        assert_eq!(w1.start_date, "2026-12-25");
        assert_eq!(w1.next_reset_date, "2027-01-25");

        // Dec 24 with reset_day=25 -> [2026-11-25, 2026-12-25)
        let w2 = cycle_window_for(ts("2026-12-24T23:59:59Z"), &utc(), 25);
        assert_eq!(w2.start_date, "2026-11-25");
        assert_eq!(w2.next_reset_date, "2026-12-25");

        // Jan 10 with reset_day=25 -> [2026-12-25, 2027-01-25)
        let w3 = cycle_window_for(ts("2027-01-10T12:00:00Z"), &utc(), 25);
        assert_eq!(w3.start_date, "2026-12-25");
        assert_eq!(w3.next_reset_date, "2027-01-25");

        // Feb with reset_day=31 clamps cleanly to Feb 28
        let w4 = cycle_window_for(ts("2026-02-28T01:00:00Z"), &utc(), 31);
        assert_eq!(w4.start_date, "2026-02-28");
        assert_eq!(w4.next_reset_date, "2026-03-31");
    }

    #[test]
    fn guard_blocks_at_limit_persists_across_restart_and_resets_on_reset_day() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = spend_ledger_path(dir.path());
        let now = ts("2026-12-26T18:00:00Z");

        let guard = SpendGuard::new_at(
            vec![gemini_rule(9.50, 25)],
            PricingCatalog::default(),
            utc(),
            Some(ledger.clone()),
            now,
        );
        assert!(
            guard
                .check_allowed_at("gemini", "gemini-2.5-flash", now)
                .is_ok()
        );
        // Record $9.50 worth of gemini-2.5-flash output (3.8M output tokens @ $2.50/1M = $9.50)
        let added = guard.record_usage_at("gemini", "gemini-2.5-flash", 0, 0, 3_800_000, now);
        assert!((added - 9.50).abs() < 1e-6);

        // Both chat model AND decision-2 share the same gemini bucket and are now blocked!
        assert!(matches!(
            guard.check_allowed_at("gemini", "gemini-decision-2", now),
            Err(SpendBlocked::LimitExceeded { .. })
        ));

        // Restart: replaying the ledger preserves the blocked state on Dec 26.
        let reloaded = SpendGuard::new_at(
            vec![gemini_rule(9.50, 25)],
            PricingCatalog::default(),
            utc(),
            Some(ledger),
            ts("2027-01-20T00:00:00Z"),
        );
        assert!(matches!(
            reloaded.check_allowed_at("gemini", "gemini-2.5-flash", ts("2027-01-20T00:00:00Z")),
            Err(SpendBlocked::LimitExceeded { .. })
        ));

        // On Jan 25 (reset_day=25), the cycle rolls over and calls are allowed again.
        let after_reset = ts("2027-01-25T00:00:01Z");
        assert!(
            reloaded
                .check_allowed_at("gemini", "gemini-2.5-flash", after_reset)
                .is_ok()
        );
        let status = &reloaded.statuses_at(after_reset)[0];
        assert!(!status.blocked);
        assert_eq!(status.spent_usd, 0.0);
        assert_eq!(status.next_reset, "2027-02-25");
    }

    #[test]
    fn guard_fails_closed_for_unpriced_model_and_matches_gemini_endpoints() {
        let guard = SpendGuard::new(
            vec![gemini_rule(9.50, 25)],
            PricingCatalog::default(),
            utc(),
            None,
        );
        assert!(matches!(
            guard.check_allowed("gemini", "unknown-future-model"),
            Err(SpendBlocked::UnpricedModel { .. })
        ));
        assert_eq!(
            guard.bucket_for_provider(
                "google-chat",
                "https://generativelanguage.googleapis.com/v1beta/openai",
                "OTHER_KEY"
            ),
            Some("gemini".into())
        );
        assert_eq!(
            guard.bucket_for_provider("my-llm", "https://custom.example/v1", "GEMINI_API_KEY"),
            Some("gemini".into())
        );
        assert_eq!(
            guard.bucket_for_provider(
                "openrouter",
                "https://openrouter.ai/api/v1",
                "OPENROUTER_API_KEY"
            ),
            None
        );
    }

    #[tokio::test]
    async fn spend_limited_provider_blocks_call_without_hitting_inner_provider() {
        let guard = Arc::new(SpendGuard::new(
            vec![gemini_rule(0.10, 25)],
            PricingCatalog::default(),
            utc(),
            None,
        ));
        let mock = Arc::new(MockProvider::new("gemini-2.5-flash"));
        let mut resp = CompletionResponse::text("first ok");
        resp.usage = Some(Usage {
            prompt_tokens: 0,
            completion_tokens: 40_000, // 40k @ $2.50/1M = $0.10 -> hits cap
            total_tokens: 40_000,
            cached_prompt_tokens: None,
            reasoning_tokens: None,
        });
        mock.push(resp);
        mock.push(CompletionResponse::text("should never be called"));

        let limited = SpendLimitedProvider::new(mock.clone(), "gemini", Arc::clone(&guard));
        let ok = limited
            .complete(CompletionRequest::new(vec![Message::user("hi")]))
            .await
            .expect("first call allowed");
        assert_eq!(ok.content.as_deref(), Some("first ok"));

        let err = limited
            .complete(CompletionRequest::new(vec![Message::user("again")]))
            .await
            .expect_err("second call must be blocked before hitting upstream");
        assert!(
            matches!(err, ProviderError::SpendLimitExceeded(_)),
            "{err:?}"
        );
        assert_eq!(
            mock.received_requests().len(),
            1,
            "inner provider must not receive blocked calls"
        );
    }

    #[tokio::test]
    async fn spend_limited_provider_meters_streaming_and_missing_usage_fallback() {
        let guard = Arc::new(SpendGuard::new_utc(
            vec![gemini_rule(0.05, 25)],
            PricingCatalog::default(),
            None,
        ));
        let mock = Arc::new(MockProvider::new("gemini-2.5-flash"));
        // First response has no usage -> exercises byte-estimate fallback & 80% warning path.
        mock.push(CompletionResponse::text("fallback reply"));
        // Second response (streamed) carries exact usage that hits the $0.05 cap.
        let mut streamed = CompletionResponse::text("streamed reply");
        streamed.usage = Some(Usage {
            prompt_tokens: 0,
            completion_tokens: 20_000, // 20k @ $2.50/1M = $0.05
            total_tokens: 20_000,
            cached_prompt_tokens: None,
            reasoning_tokens: None,
        });
        mock.push(streamed);
        mock.push(CompletionResponse::text("never streamed"));

        let limited = SpendLimitedProvider::new(mock.clone(), "gemini", Arc::clone(&guard));
        let _ = limited
            .complete(CompletionRequest::new(vec![Message::user("hello")]))
            .await
            .expect("first call ok");
        assert!(guard.statuses()[0].spent_usd >= 0.0);

        let mut stream = limited
            .complete_stream(CompletionRequest::new(vec![Message::user("stream me")]))
            .await
            .expect("stream start ok");
        while let Some(item) = stream.next().await {
            let _ = item.expect("stream item ok");
        }
        assert!(guard.statuses()[0].blocked);

        let blocked_err = limited
            .complete_stream(CompletionRequest::new(vec![Message::user("blocked")]))
            .await
            .err()
            .expect("third stream must be blocked");
        assert!(matches!(blocked_err, ProviderError::SpendLimitExceeded(_)));
        assert!(blocked_err.to_string().contains("monthly spend limit"));
        assert_eq!(mock.received_requests().len(), 2);
    }

    #[test]
    fn spend_blocked_display_and_ledger_skips_malformed_lines() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = spend_ledger_path(dir.path());
        fs::create_dir_all(ledger.parent().unwrap()).unwrap();
        let now = ts("2026-12-26T18:00:00Z");
        let valid_line = serde_json::to_string(&SpendRecord {
            ts_ms: now.as_millisecond(),
            bucket: "gemini".into(),
            model: "gemini-2.5-flash".into(),
            prompt_tokens: 1000,
            cached_prompt_tokens: 0,
            completion_tokens: 1000,
            cost_usd: 8.00,
        })
        .unwrap();
        // Mix blank line, corrupt JSON, old-cycle record, and valid record.
        let old_line = serde_json::to_string(&SpendRecord {
            ts_ms: ts("2026-11-10T00:00:00Z").as_millisecond(),
            bucket: "gemini".into(),
            model: "gemini-2.5-flash".into(),
            prompt_tokens: 1000,
            cached_prompt_tokens: 0,
            completion_tokens: 1000,
            cost_usd: 5.00,
        })
        .unwrap();
        fs::write(&ledger, format!("\nnot-json\n{old_line}\n{valid_line}\n")).unwrap();

        let guard = SpendGuard::new_at(
            vec![gemini_rule(9.50, 25)],
            PricingCatalog::default(),
            utc(),
            Some(ledger),
            now,
        );
        // Only the valid current-cycle $8.00 counts (84% -> triggers 80% warning on next usage).
        assert!((guard.statuses_at(now)[0].spent_usd - 8.00).abs() < 1e-4);
        guard.record_usage_at("gemini", "gemini-decision-2", 100_000, 0, 0, now);

        let unpriced = SpendBlocked::UnpricedModel {
            bucket: "gemini".into(),
            model: "mystery".into(),
        };
        assert!(unpriced.to_string().contains("no pricing rates"));
    }
}
