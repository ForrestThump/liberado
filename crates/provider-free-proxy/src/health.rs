//! In-memory candidate health tracking: cooldowns on refusal and stickiness on recent success.
//!
//! Benchmark order tells the router which free model is strongest in theory; health memory tells
//! it which candidates are actually answering right now. Failed models move behind healthy ones
//! until their cooldown expires (never hard-dropped, so an all-cooled pool still has a fallback),
//! and a recently successful model stays at the front during multi-turn chats.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, Instant};

use reqwest::header::RETRY_AFTER;

use crate::service::RouteCandidate;

/// Default initial cooldown after a `429` or rate-limit refusal.
pub const DEFAULT_RATE_LIMIT_BASE: Duration = Duration::from_secs(60);
/// Cap on exponential backoff for repeated rate-limit refusals.
pub const DEFAULT_RATE_LIMIT_MAX: Duration = Duration::from_secs(600);
/// Cooldown for dead/missing routes (`403`, `404`, `"no endpoints found"`).
pub const DEFAULT_DEAD_ENDPOINT_COOLDOWN: Duration = Duration::from_secs(900);
/// Default initial cooldown for `5xx`, timeout, or transport errors.
pub const DEFAULT_TRANSIENT_BASE: Duration = Duration::from_secs(60);
/// Cap on exponential backoff for repeated transient errors.
pub const DEFAULT_TRANSIENT_MAX: Duration = Duration::from_secs(300);
/// How long a healthy candidate keeps fast-lane stickiness after a successful response.
pub const DEFAULT_STICKY_WINDOW: Duration = Duration::from_secs(180);

/// Why a candidate failed — determines how long to park it before retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// Upstream rate limit (`429` or rate-limit body text), optionally carrying `Retry-After`.
    RateLimit { retry_after: Option<Duration> },
    /// Route is gone or forbidden for this key (`403`, `404`, no endpoints, invalid model).
    DeadEndpoint,
    /// Transient server error (`5xx`, `408`, `402`), timeout, or transport error.
    Transient,
}

/// Durations that govern cooldowns and recent-winner stickiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthPolicy {
    pub rate_limit_base: Duration,
    pub rate_limit_max: Duration,
    pub dead_endpoint_cooldown: Duration,
    pub transient_base: Duration,
    pub transient_max: Duration,
    pub sticky_window: Duration,
}

impl Default for HealthPolicy {
    fn default() -> Self {
        Self {
            rate_limit_base: DEFAULT_RATE_LIMIT_BASE,
            rate_limit_max: DEFAULT_RATE_LIMIT_MAX,
            dead_endpoint_cooldown: DEFAULT_DEAD_ENDPOINT_COOLDOWN,
            transient_base: DEFAULT_TRANSIENT_BASE,
            transient_max: DEFAULT_TRANSIENT_MAX,
            sticky_window: DEFAULT_STICKY_WINDOW,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct CandidateState {
    cooled_until: Option<Instant>,
    consecutive_failures: u32,
    last_success: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CandidateTier {
    Sticky(Instant),
    Healthy,
    Cooled(Instant),
}

/// Shared, thread-safe health table keyed by `RouteCandidate::public_id`.
#[derive(Debug)]
pub struct CandidateHealth {
    policy: HealthPolicy,
    states: RwLock<HashMap<String, CandidateState>>,
}

impl CandidateHealth {
    pub fn new(policy: HealthPolicy) -> Self {
        Self {
            policy,
            states: RwLock::new(HashMap::new()),
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(HealthPolicy::default())
    }

    /// Mark `public_id` healthy and eligible for sticky fast-lane selection.
    pub fn record_success(&self, public_id: &str) {
        self.record_success_at(public_id, Instant::now());
    }

    pub(crate) fn record_success_at(&self, public_id: &str, now: Instant) {
        let mut guard = self.states.write().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(public_id.to_string()).or_default();
        entry.cooled_until = None;
        entry.consecutive_failures = 0;
        entry.last_success = Some(now);
    }

    /// Record a candidate-scoped failure and return the applied cooldown duration.
    pub fn record_failure(&self, public_id: &str, kind: FailureKind) -> Duration {
        self.record_failure_at(public_id, kind, Instant::now())
    }

    pub(crate) fn record_failure_at(
        &self,
        public_id: &str,
        kind: FailureKind,
        now: Instant,
    ) -> Duration {
        let mut guard = self.states.write().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(public_id.to_string()).or_default();
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        entry.last_success = None;
        let cooldown = cooldown_for(self.policy, kind, entry.consecutive_failures);
        entry.cooled_until = Some(now + cooldown);
        cooldown
    }

    /// Re-order `ranked` candidates: sticky winners first, then healthy in benchmark order, then
    /// cooled candidates ordered by soonest cooldown expiry.
    pub fn order_candidates(&self, ranked: &[RouteCandidate]) -> Vec<RouteCandidate> {
        self.order_candidates_at(ranked, Instant::now())
    }

    pub(crate) fn order_candidates_at(
        &self,
        ranked: &[RouteCandidate],
        now: Instant,
    ) -> Vec<RouteCandidate> {
        let guard = self.states.read().unwrap_or_else(|e| e.into_inner());
        let mut keyed: Vec<(CandidateTier, usize, &RouteCandidate)> = ranked
            .iter()
            .enumerate()
            .map(|(idx, cand)| {
                let tier =
                    classify_tier(guard.get(&cand.public_id), now, self.policy.sticky_window);
                (tier, idx, cand)
            })
            .collect();
        keyed.sort_by(|(ta, ia, _), (tb, ib, _)| cmp_tier(*ta, *tb).then_with(|| ia.cmp(ib)));
        keyed.into_iter().map(|(_, _, cand)| cand.clone()).collect()
    }
}

/// Extract a numeric `Retry-After` delay (in seconds) from upstream response headers.
pub fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    raw.parse::<f64>()
        .ok()
        .filter(|secs| secs.is_finite() && *secs >= 0.0)
        .map(Duration::from_secs_f64)
}

/// Map an upstream refusal status + body text to a cooldown category.
pub fn classify_failure_kind(
    status: u16,
    body_text: &str,
    retry_after: Option<Duration>,
) -> FailureKind {
    match status {
        429 => FailureKind::RateLimit { retry_after },
        403 | 404 => FailureKind::DeadEndpoint,
        400 => classify_400_body(body_text, retry_after),
        _ => FailureKind::Transient,
    }
}

fn classify_400_body(body_text: &str, retry_after: Option<Duration>) -> FailureKind {
    let lowered = body_text.to_ascii_lowercase();
    const DEAD_MARKERS: &[&str] = &[
        "no endpoints found",
        "no allowed providers",
        "not a valid model",
        "no auth provider found",
    ];
    if DEAD_MARKERS.iter().any(|m| lowered.contains(m)) {
        return FailureKind::DeadEndpoint;
    }
    const RATE_LIMIT_MARKERS: &[&str] = &[
        "rate limit exceeded",
        "too many requests",
        "resource_exhausted",
    ];
    if RATE_LIMIT_MARKERS.iter().any(|m| lowered.contains(m)) {
        return FailureKind::RateLimit { retry_after };
    }
    FailureKind::Transient
}

fn cooldown_for(policy: HealthPolicy, kind: FailureKind, consecutive_failures: u32) -> Duration {
    match kind {
        FailureKind::RateLimit { retry_after } => {
            let backoff = backoff_duration(
                policy.rate_limit_base,
                policy.rate_limit_max,
                consecutive_failures,
            );
            match retry_after {
                Some(ra) => backoff.max(ra).min(policy.rate_limit_max),
                None => backoff,
            }
        }
        FailureKind::DeadEndpoint => policy.dead_endpoint_cooldown,
        FailureKind::Transient => backoff_duration(
            policy.transient_base,
            policy.transient_max,
            consecutive_failures,
        ),
    }
}

fn backoff_duration(base: Duration, max: Duration, consecutive_failures: u32) -> Duration {
    let shift = consecutive_failures.saturating_sub(1).min(4);
    let mult = 1u32 << shift;
    base.saturating_mul(mult).min(max)
}

fn classify_tier(
    state: Option<&CandidateState>,
    now: Instant,
    sticky_window: Duration,
) -> CandidateTier {
    let Some(state) = state else {
        return CandidateTier::Healthy;
    };
    if let Some(until) = state.cooled_until.filter(|&u| u > now) {
        return CandidateTier::Cooled(until);
    }
    if let Some(ts) = state
        .last_success
        .filter(|&ts| now.saturating_duration_since(ts) < sticky_window)
    {
        return CandidateTier::Sticky(ts);
    }
    CandidateTier::Healthy
}

fn cmp_tier(a: CandidateTier, b: CandidateTier) -> Ordering {
    match (a, b) {
        (CandidateTier::Sticky(ta), CandidateTier::Sticky(tb)) => tb.cmp(&ta),
        (CandidateTier::Sticky(_), _) => Ordering::Less,
        (_, CandidateTier::Sticky(_)) => Ordering::Greater,
        (CandidateTier::Healthy, CandidateTier::Healthy) => Ordering::Equal,
        (CandidateTier::Healthy, CandidateTier::Cooled(_)) => Ordering::Less,
        (CandidateTier::Cooled(_), CandidateTier::Healthy) => Ordering::Greater,
        (CandidateTier::Cooled(ua), CandidateTier::Cooled(ub)) => ua.cmp(&ub),
    }
}

#[cfg(test)]
mod tests {
    use reqwest::header::{HeaderMap, HeaderValue};

    use super::*;

    fn cand(id: &str) -> RouteCandidate {
        RouteCandidate {
            public_id: id.to_string(),
            upstream_id: id.to_string(),
            provider: "test".to_string(),
        }
    }

    fn ids(cands: Vec<RouteCandidate>) -> Vec<String> {
        cands.into_iter().map(|c| c.public_id).collect()
    }

    #[test]
    fn rate_limited_candidate_moves_behind_healthy_and_backs_off() {
        let health = CandidateHealth::with_defaults();
        let ranked = vec![cand("a"), cand("b"), cand("c")];
        let t0 = Instant::now();

        let cd1 = health.record_failure_at("a", FailureKind::RateLimit { retry_after: None }, t0);
        assert_eq!(cd1, Duration::from_secs(60));
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(30))),
            vec!["b", "c", "a"]
        );

        // Once cooldown expires, original benchmark order resumes.
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(61))),
            vec!["a", "b", "c"]
        );

        // Repeated 429 doubles the cooldown up to the cap.
        let cd2 = health.record_failure_at(
            "a",
            FailureKind::RateLimit { retry_after: None },
            t0 + Duration::from_secs(61),
        );
        assert_eq!(cd2, Duration::from_secs(120));

        // Larger Retry-After is honoured, capped at rate_limit_max.
        let cd3 = health.record_failure_at(
            "a",
            FailureKind::RateLimit {
                retry_after: Some(Duration::from_secs(500)),
            },
            t0 + Duration::from_secs(200),
        );
        assert_eq!(cd3, Duration::from_secs(500));

        let cd4 = health.record_failure_at(
            "a",
            FailureKind::RateLimit {
                retry_after: Some(Duration::from_secs(9_999)),
            },
            t0 + Duration::from_secs(800),
        );
        assert_eq!(cd4, DEFAULT_RATE_LIMIT_MAX);
    }

    #[test]
    fn dead_endpoint_cools_longer_than_transient_error() {
        let health = CandidateHealth::with_defaults();
        let ranked = vec![cand("dead"), cand("flaky"), cand("ok")];
        let t0 = Instant::now();

        let dead_cd = health.record_failure_at("dead", FailureKind::DeadEndpoint, t0);
        let flaky_cd = health.record_failure_at("flaky", FailureKind::Transient, t0);
        assert_eq!(dead_cd, DEFAULT_DEAD_ENDPOINT_COOLDOWN);
        assert_eq!(flaky_cd, DEFAULT_TRANSIENT_BASE);

        // Healthy first; among cooled candidates, soonest-to-recover ("flaky") comes before "dead".
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(10))),
            vec!["ok", "flaky", "dead"]
        );
    }

    #[test]
    fn sticky_winner_leads_within_window_then_yields_to_benchmark_order() {
        let health = CandidateHealth::with_defaults();
        let ranked = vec![cand("a"), cand("b"), cand("c")];
        let t0 = Instant::now();

        health.record_success_at("b", t0);
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(30))),
            vec!["b", "a", "c"]
        );

        // Newer sticky winner beats older sticky winner.
        health.record_success_at("c", t0 + Duration::from_secs(40));
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(50))),
            vec!["c", "b", "a"]
        );

        // A failure strips sticky status immediately.
        health.record_failure_at("c", FailureKind::Transient, t0 + Duration::from_secs(60));
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(70))),
            vec!["b", "a", "c"]
        );

        // After the sticky window expires (and cooldown passes), benchmark order resumes.
        assert_eq!(
            ids(health.order_candidates_at(&ranked, t0 + Duration::from_secs(250))),
            vec!["a", "b", "c"]
        );
    }

    #[test]
    fn success_resets_consecutive_failure_backoff() {
        let health = CandidateHealth::with_defaults();
        let t0 = Instant::now();

        health.record_failure_at("a", FailureKind::RateLimit { retry_after: None }, t0);
        health.record_failure_at("a", FailureKind::RateLimit { retry_after: None }, t0);
        health.record_success_at("a", t0 + Duration::from_secs(1));

        let cd = health.record_failure_at(
            "a",
            FailureKind::RateLimit { retry_after: None },
            t0 + Duration::from_secs(2),
        );
        assert_eq!(cd, DEFAULT_RATE_LIMIT_BASE);
    }

    #[test]
    fn parse_retry_after_handles_ints_floats_and_invalid_values() {
        let mut headers = HeaderMap::new();
        assert_eq!(parse_retry_after(&headers), None);

        headers.insert(RETRY_AFTER, HeaderValue::from_static("45"));
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(45)));

        headers.insert(RETRY_AFTER, HeaderValue::from_static("1.5"));
        assert_eq!(
            parse_retry_after(&headers),
            Some(Duration::from_millis(1500))
        );

        headers.insert(RETRY_AFTER, HeaderValue::from_static("   "));
        assert_eq!(parse_retry_after(&headers), None);

        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("Wed, 21 Oct 2026 07:28:00 GMT"),
        );
        assert_eq!(parse_retry_after(&headers), None);

        headers.insert(RETRY_AFTER, HeaderValue::from_static("-10"));
        assert_eq!(parse_retry_after(&headers), None);
    }

    #[test]
    fn failure_kind_classification_distinguishes_dead_rate_limit_and_transient() {
        assert_eq!(
            classify_failure_kind(429, "", Some(Duration::from_secs(30))),
            FailureKind::RateLimit {
                retry_after: Some(Duration::from_secs(30))
            }
        );
        assert_eq!(
            classify_failure_kind(404, "", None),
            FailureKind::DeadEndpoint
        );
        assert_eq!(
            classify_failure_kind(403, "", None),
            FailureKind::DeadEndpoint
        );
        assert_eq!(
            classify_failure_kind(400, "No endpoints found for model", None),
            FailureKind::DeadEndpoint
        );
        assert_eq!(
            classify_failure_kind(400, "RESOURCE_EXHAUSTED: quota", None),
            FailureKind::RateLimit { retry_after: None }
        );
        assert_eq!(
            classify_failure_kind(400, "Provider returned error", None),
            FailureKind::Transient
        );
        assert_eq!(
            classify_failure_kind(503, "busy", None),
            FailureKind::Transient
        );
    }
}
