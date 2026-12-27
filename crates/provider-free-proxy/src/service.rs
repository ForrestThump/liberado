//! The routing policy, separated from HTTP plumbing so it can be exercised without axum.
//!
//! [`ProxyService`] turns an incoming OpenAI-shaped chat-completions body into an upstream call
//! against exactly one of the ranked free models:
//!
//! - `model` absent / `"auto"` / `""` → best-ranked free model, then fall through the ranking;
//! - `model` naming a slug in the current free set → honoured alone (an explicit choice *inside*
//!   the mandate; no walk to the next-best model);
//! - anything else → refused with 400 and the nearest ranked alternatives. Silently remapping a
//!   named model would hide a paid-model intent; refusing says it out loud.
//!
//! Failover walks down the ranking when upstream refuses a candidate for reasons that are about
//! *the candidate* — rate limits, quota, 403, 5xx, timeouts, unknown/no-endpoint models. A payload
//! problem (400 with an unrecognized shape) must NOT trigger failover: retrying a broken request
//! on five models just spends five free quotas instead of one.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::free::FreeModel;
use crate::health::{CandidateHealth, FailureKind};
use crate::providers::UpstreamRegistry;
use crate::resolver::{BestFreeModelResolver, Resolution};

/// Upstream error statuses that say "this model specifically cannot serve you right now" —
/// worth spending another candidate on. 5xx is handled as a range in [`ProxyService::should_fail_over`].
/// 403 is candidate-scoped (NVIDIA playground forbids a SKU the key cannot call); 401 is not
/// (the key itself failed).
const FAILOVER_STATUSES: [u16; 5] = [402, 403, 404, 408, 429];

/// Phrases in an upstream error body that mean the *model* is unusable (rather than our payload
/// being wrong). Matched case-insensitively on the raw text.
const MODEL_ERROR_MARKERS: &[&str] = &[
    "no endpoints found",
    "no allowed providers",
    "not a valid model",
    "no auth provider found",
    "rate limit exceeded",
    "too many requests",
    "resource_exhausted",
    "provider returned error",
];

/// Default per-candidate header timeout. A hanging peer must not pin the whole ranking walk,
/// while an active streaming body is allowed to continue once headers arrive.
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration =
    Duration::from_secs(crate::settings::DEFAULT_ATTEMPT_TIMEOUT_SECS);
/// TCP/TLS connect timeout shared by upstream HTTP requests.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Per-chunk read timeout for established responses so stalled streams still terminate cleanly.
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Why sending one upstream request failed before a response arrived.
#[derive(Debug)]
pub enum AttemptSendError {
    Timeout(Duration),
    Transport(reqwest::Error),
}

impl AttemptSendError {
    /// Human-safe, secret-redacted description for logs and `ProviderError::Transport`.
    pub fn describe(self) -> String {
        match self {
            Self::Timeout(limit) => format!(
                "upstream timed out after {}ms waiting for response headers",
                limit.as_millis()
            ),
            Self::Transport(error) => crate::redact_http::transport(error),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    /// The caller named a model outside the current free set.
    #[error(
        "requested model {requested:?} is not a currently-free model; ranked free options: {alternatives}"
    )]
    NotFree {
        requested: String,
        alternatives: String,
    },
    /// No resolution exists yet (first discovery failed).
    #[error(transparent)]
    Resolve(#[from] crate::resolver::ResolveError),
}

/// One attempt's verdict: done (response ready to relay) or try the next candidate.
pub enum AttemptOutcome {
    Ready(reqwest::Response),
    Failed(String),
}

/// One ranked candidate with enough identity to POST to the right vendor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCandidate {
    /// Proxy-facing id (`groq/llama-3.1-8b-instant`).
    pub public_id: String,
    /// Native id the vendor's `/chat/completions` expects.
    pub upstream_id: String,
    /// Provider slug used to look up base URL + key.
    pub provider: String,
}

impl RouteCandidate {
    pub fn from_model(m: &FreeModel) -> Self {
        Self {
            public_id: m.id.clone(),
            upstream_id: m.upstream_id.clone(),
            provider: m.provider.clone(),
        }
    }
}

#[derive(Clone)]
pub struct ProxyService {
    pub resolver: Arc<BestFreeModelResolver>,
    pub http: reqwest::Client,
    pub config: ProxyConfig,
    pub health: Arc<CandidateHealth>,
    pub spend_guard: Option<Arc<liberado_provider::SpendGuard>>,
}

/// Static wiring for the proxy.
#[derive(Debug, Clone)]
pub struct ProxyConfig {
    /// How many ranked candidates one request may walk through before giving up.
    pub max_attempts: u32,
    /// Per-candidate HTTP timeout. Transport/timeout errors fail over; they are not 502 until
    /// the ranking is exhausted.
    pub attempt_timeout: Duration,
    /// Configured upstreams keyed by provider slug. Keys live only here.
    pub registry: UpstreamRegistry,
}

impl ProxyConfig {
    /// Single-upstream fixture used by unit and seam tests.
    pub fn single(
        upstream_base: impl Into<String>,
        upstream_api_key: impl Into<String>,
        max_attempts: u32,
    ) -> Self {
        Self {
            max_attempts,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            registry: UpstreamRegistry::from_upstreams([
                crate::providers::Upstream::new_for_tests(
                    "test",
                    upstream_base,
                    upstream_api_key,
                    crate::providers::BillingKind::RateLimitedFree,
                ),
            ]),
        }
    }
}

impl ProxyService {
    pub fn new(resolver: Arc<BestFreeModelResolver>, config: ProxyConfig) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(DEFAULT_CONNECT_TIMEOUT)
            .read_timeout(DEFAULT_READ_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            resolver,
            http,
            config,
            health: Arc::new(CandidateHealth::with_defaults()),
            spend_guard: None,
        }
    }

    /// Attach a shared monthly spend guard so capped provider adapters (e.g. `gemini` on a billed
    /// Google AI Studio key) are gated and metered against the shared bucket.
    pub fn with_spend_guard(mut self, guard: Arc<liberado_provider::SpendGuard>) -> Self {
        self.spend_guard = Some(guard);
        self
    }

    /// Resolve the ordered candidate slugs for one incoming request body.
    ///
    /// Public for tests; the HTTP layer wraps this in status codes.
    pub async fn candidates_for(&self, body: &Value) -> Result<Vec<RouteCandidate>, RouteError> {
        let requested = body["model"].as_str().unwrap_or("").trim();
        let explicit = !requested.is_empty() && requested != "auto";
        if !explicit {
            return self.top_candidates().await;
        }

        let resolution = self.resolution().await?;
        // An explicitly-named slug gets no failover beyond itself unless it too fails over —
        // but it MUST be in the free set, whatever it is.
        if let Some(m) = resolution.ranked.iter().find(|m| m.id == requested) {
            return Ok(vec![RouteCandidate::from_model(m)]);
        }
        Err(RouteError::NotFree {
            requested: requested.to_string(),
            alternatives: top_list(&resolution, 3).join(", "),
        })
    }

    /// Ranked candidates for auto-routing: health-adjusted (sticky winners first, then healthy in
    /// benchmark order, then cooled models), capped at `max_attempts`.
    pub async fn top_candidates(&self) -> Result<Vec<RouteCandidate>, RouteError> {
        let resolution = self.resolution().await?;
        let ranked: Vec<RouteCandidate> = resolution
            .ranked
            .iter()
            .map(RouteCandidate::from_model)
            .collect();
        let ordered = self.health.order_candidates(&ranked);
        Ok(ordered
            .into_iter()
            .take(self.config.max_attempts.max(1) as usize)
            .collect())
    }

    /// Record a successful upstream reply so this candidate stays sticky for follow-up turns.
    pub fn record_success(&self, public_id: &str) {
        self.health.record_success(public_id);
    }

    /// Record a candidate-scoped refusal or transport failure and return its cooldown duration.
    pub fn record_failure(&self, public_id: &str, kind: FailureKind) -> Duration {
        self.health.record_failure(public_id, kind)
    }

    /// POST `body` to `url` with a response-header timeout (`config.attempt_timeout`).
    ///
    /// Wrapping `send()` rather than attaching a whole-body `.timeout()` lets an active streaming
    /// response run past `attempt_timeout` while still failing over fast when an upstream hangs
    /// before answering.
    pub async fn post_chat_json(
        &self,
        url: &str,
        bearer: &str,
        body: &Value,
    ) -> Result<reqwest::Response, AttemptSendError> {
        let fut = self.http.post(url).bearer_auth(bearer).json(body).send();
        match tokio::time::timeout(self.config.attempt_timeout, fut).await {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) => Err(AttemptSendError::Transport(error)),
            Err(_) => Err(AttemptSendError::Timeout(self.config.attempt_timeout)),
        }
    }

    async fn resolution(&self) -> Result<Resolution, RouteError> {
        Ok(self.resolver.current().await?)
    }

    /// Issue the upstream call for one candidate and classify the result.
    pub fn classify_response(&self, response: reqwest::Response) -> AttemptOutcome {
        let status = response.status();
        if status.is_success() {
            return AttemptOutcome::Ready(response);
        }
        AttemptOutcome::Failed(format!("HTTP {status}"))
    }

    /// Decide whether an upstream failure justifies trying the next-ranked model.
    ///
    /// The body text decides borderline cases: a 400 whose message names the model or its
    /// endpoints is a candidate problem (fail over); any other 400 is a payload problem (do not).
    pub fn should_fail_over(&self, status: u16, body_text: &str) -> bool {
        if FAILOVER_STATUSES.contains(&status) {
            return true;
        }
        if (500..=599).contains(&status) {
            return true;
        }
        if status == 400 {
            let lowered = body_text.to_ascii_lowercase();
            return MODEL_ERROR_MARKERS.iter().any(|m| lowered.contains(m));
        }
        false
    }

    /// The chat-completions URL for a provider slug, if that adapter is configured.
    pub fn chat_endpoint_for(&self, provider: &str) -> Option<String> {
        self.config
            .registry
            .get(provider)
            .map(|up| format!("{}/chat/completions", up.base_url.trim_end_matches('/')))
    }

    /// Rewrite the body's model field to `slug`.
    pub fn rewrite_model(body: &mut Value, slug: &str) {
        body["model"] = json!(slug);
    }
}

fn top_list(resolution: &Resolution, n: usize) -> Vec<String> {
    resolution.ranked_ids().into_iter().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::free::FreeModel;
    use crate::rank::ModelScores;

    struct FixedDiscovery(Vec<FreeModel>);
    #[async_trait::async_trait]
    impl crate::resolver::FreeModelDiscovery for FixedDiscovery {
        async fn discover(&self) -> Result<Vec<FreeModel>, String> {
            Ok(self.0.clone())
        }
    }

    struct FailingBenchmarks;
    #[async_trait::async_trait]
    impl crate::resolver::CodingBenchmarkSource for FailingBenchmarks {
        async fn coding_benchmark_rows(&self) -> Result<Vec<(String, ModelScores)>, String> {
            Err("unavailable".into())
        }
    }

    struct EmptyScrapes;
    #[async_trait::async_trait]
    impl crate::resolver::ScrapeRankingSource for EmptyScrapes {
        async fn scraped_leaderboard_rows(&self) -> Vec<(String, ModelScores)> {
            Vec::new()
        }
    }

    fn fm(id: &str, ctx: u64, tools: bool) -> FreeModel {
        FreeModel::fixture(id, ctx, tools)
    }

    fn public_ids(cands: Vec<RouteCandidate>) -> Vec<String> {
        cands.into_iter().map(|c| c.public_id).collect()
    }

    fn service() -> ProxyService {
        let resolver = Arc::new(BestFreeModelResolver::new(
            Arc::new(FixedDiscovery(vec![
                fm("best/m", 100_000, true),
                fm("second/m", 64_000, true),
                fm("third/m", 32_000, false),
            ])),
            Arc::new(FailingBenchmarks),
            Arc::new(EmptyScrapes),
            std::time::Duration::from_secs(3600),
        ));
        ProxyService::new(
            resolver,
            ProxyConfig::single("https://up.example/api/v1/", "sk", 2),
        )
    }

    #[tokio::test]
    async fn auto_bodies_get_the_ranked_top_candidates() {
        for model in [None, Some("auto"), Some("  ")] {
            let body = match model {
                None => json!({"messages": []}),
                Some(m) => json!({"model": m, "messages": []}),
            };
            let got = public_ids(service().candidates_for(&body).await.expect("candidates"));
            assert_eq!(got, vec!["best/m", "second/m"], "model={model:?}");
        }
    }

    #[tokio::test]
    async fn an_explicit_free_slug_is_honoured_alone() {
        let body = json!({"model": "third/m", "messages": []});
        assert_eq!(
            public_ids(service().candidates_for(&body).await.expect("candidates")),
            vec!["third/m"]
        );
    }

    #[tokio::test]
    async fn an_explicit_paid_or_unknown_slug_is_refused_with_alternatives() {
        let body = json!({"model": "openai/gpt-4o", "messages": []});
        let err = service()
            .candidates_for(&body)
            .await
            .expect_err("must refuse");
        let RouteError::NotFree {
            requested,
            alternatives,
        } = err
        else {
            panic!("expected NotFree");
        };
        assert_eq!(requested, "openai/gpt-4o");
        assert!(alternatives.starts_with("best/m"), "{alternatives}");
    }

    #[test]
    fn candidate_failure_statuses_fail_over() {
        let svc = test_service();
        for s in [402u16, 403, 404, 408, 429] {
            assert!(svc.should_fail_over(s, ""), "{s} should fail over");
        }
        for s in [500u16, 502, 503, 529] {
            assert!(svc.should_fail_over(s, "internal"), "{s} should fail over");
        }
        assert!(!svc.should_fail_over(401, "bad key"));
    }

    #[test]
    fn a_400_about_the_model_fails_over_but_a_payload_400_does_not() {
        let svc = test_service();
        assert!(svc.should_fail_over(
            400,
            "{\"error\":{\"message\":\"No endpoints found for z-ai/gone\"}}"
        ));
        assert!(svc.should_fail_over(400, "Rate limit exceeded for this model"));
        assert!(svc.should_fail_over(400, "too many requests"));
        assert!(svc.should_fail_over(400, "RESOURCE_EXHAUSTED: quota"));
        assert!(svc.should_fail_over(
            400,
            r#"{"error":{"message":"Provider returned error","metadata":{"provider_name":"Nvidia"}}}"#
        ));
        assert!(!svc.should_fail_over(400, "'messages' must be an array"));
    }

    #[test]
    fn model_field_is_rewritten_in_place() {
        let mut body = json!({"model": "auto", "messages": []});
        ProxyService::rewrite_model(&mut body, "z-ai/glm-5.2:free");
        assert_eq!(body["model"], json!("z-ai/glm-5.2:free"));
        assert!(
            body.get("messages").is_some(),
            "the rest of the body survives"
        );
    }

    #[tokio::test]
    async fn chat_endpoint_joins_paths_and_strips_trailing_slash() {
        assert_eq!(
            service().chat_endpoint_for("test").expect("test upstream"),
            "https://up.example/api/v1/chat/completions"
        );
    }

    #[tokio::test]
    async fn cooled_top_candidate_promotes_lower_ranked_healthy_models_into_attempt_window() {
        let svc = service();
        svc.record_failure("best/m", FailureKind::RateLimit { retry_after: None });
        let got = public_ids(svc.top_candidates().await.expect("candidates"));
        assert_eq!(
            got,
            vec!["second/m", "third/m"],
            "cooling #1 must let #3 enter the max_attempts=2 window"
        );
    }

    #[tokio::test]
    async fn sticky_winner_moves_to_front_of_top_candidates() {
        let svc = service();
        svc.record_success("third/m");
        let got = public_ids(svc.top_candidates().await.expect("candidates"));
        assert_eq!(got, vec!["third/m", "best/m"]);
    }

    fn test_service() -> ProxyService {
        // The failover-classifier tests never touch the network or the resolver, so a resolver
        // over empty fixtures is exactly right here.
        let resolver = Arc::new(BestFreeModelResolver::new(
            Arc::new(FixedDiscovery(vec![])),
            Arc::new(FailingBenchmarks),
            Arc::new(EmptyScrapes),
            std::time::Duration::from_secs(3600),
        ));
        ProxyService::new(
            resolver,
            ProxyConfig::single("https://up.example/api/v1", "sk", 3),
        )
    }
}
