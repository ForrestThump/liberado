//! The free-model router as an in-process [`Provider`].
//!
//! The optional HTTP proxy binary and this type share [`ProxyService`] for ranking, routing, and
//! failover policy. This module only adapts Liberado's normalized request/response types to the
//! upstream OpenAI-compatible wire format and walks the ranked candidates.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use liberado_provider::openai_compat::{
    ToolNameMap, build_tool_name_map, from_openai_response, map_status, stream_sse_response,
    to_openai_request,
};
use liberado_provider::{
    CompletionRequest, CompletionResponse, CompletionStream, Provider, ProviderError,
    ProviderResult, SpendGuard, StreamItem,
};
use serde_json::{Value, json};

use crate::bounded::read_capped;
use crate::health::{FailureKind, classify_failure_kind, parse_retry_after};
use crate::providers::{
    UpstreamRegistry, configured_upstreams, has_usable_upstream, listed_key_env_names,
};
use crate::resolver::{BestFreeModelResolver, DefaultSources};
use crate::service::{ProxyConfig, ProxyService, RouteCandidate, RouteError};
use crate::settings::ProxySettings;
use crate::spider::SpiderClient;

/// Cap on an upstream refusal body buffered for classification and error mapping.
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Why a free-router provider could not be constructed.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum FreeRouterInitError {
    #[error("no usable free-provider API key is set; export at least one of: {}", .0.join(", "))]
    NoProviderKeys(Vec<&'static str>),
}

enum CandidateAttempt {
    Ready(reqwest::Response),
    Retry(ProviderError),
    Skip,
}

/// An in-process [`Provider`] that serves only genuinely-free models across the configured
/// upstream providers, selecting the best-ranked candidate and failing over down the ranking.
pub struct FreeRouterProvider {
    service: Arc<ProxyService>,
    model: RwLock<String>,
    temperature: Option<f32>,
    reasoning_effort: Option<String>,
}

impl FreeRouterProvider {
    /// Build from the process environment.
    pub fn from_env(
        model_env: Option<&str>,
        default_model: &str,
    ) -> Result<Self, FreeRouterInitError> {
        Self::from_lookup(model_env, default_model, |key| std::env::var(key).ok())
    }

    /// Build through an injected environment lookup. No network is touched; ranking is lazy.
    pub fn from_lookup(
        model_env: Option<&str>,
        default_model: &str,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, FreeRouterInitError> {
        let upstreams = configured_upstreams(&lookup);
        if upstreams.is_empty() || !has_usable_upstream(&lookup) {
            return Err(FreeRouterInitError::NoProviderKeys(listed_key_env_names()));
        }
        let settings = ProxySettings::from_lookup(&lookup);
        let spider = SpiderClient::from_lookup(&lookup);
        let registry = UpstreamRegistry::from_upstreams(upstreams.clone());
        let sources = Arc::new(
            DefaultSources::from_upstreams(upstreams, spider)
                .with_scrape_timeout_secs(settings.scrape_timeout_secs),
        );
        let resolver = Arc::new(BestFreeModelResolver::with_defaults(
            sources,
            settings.ttl_secs,
        ));
        let service = ProxyService::new(
            resolver,
            ProxyConfig {
                max_attempts: settings.max_attempts,
                attempt_timeout: Duration::from_secs(settings.attempt_timeout_secs),
                registry,
            },
        );
        let model = model_from_lookup(model_env, default_model, &lookup);
        Ok(Self::from_service(service, model))
    }

    /// Build over an already-wired [`ProxyService`]. Used by tests and embedding callers.
    pub fn from_service(service: impl Into<Arc<ProxyService>>, model: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            model: RwLock::new(normalize_model(&model.into())),
            temperature: None,
            reasoning_effort: None,
        }
    }

    /// Attach a shared [`SpendGuard`] so any candidate whose provider bucket has a monthly cap
    /// (for example `gemini`) is checked before send and metered on completion.
    pub fn with_spend_guard(mut self, guard: Arc<SpendGuard>) -> Self {
        let updated = (*self.service).clone().with_spend_guard(guard);
        self.service = Arc::new(updated);
        self
    }

    /// Set a per-role sampling temperature that overrides the request value.
    pub fn with_temperature(mut self, temperature: Option<f32>) -> Self {
        self.temperature = temperature;
        self
    }

    /// Set a per-role reasoning effort (`off` / `low` / `medium` / `high`).
    pub fn with_reasoning_effort(mut self, effort: Option<String>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    /// Apply the per-role override chain shared by composition roots.
    pub fn with_overrides(
        mut self,
        model: Option<String>,
        temperature: Option<f32>,
        reasoning_effort: Option<String>,
    ) -> Self {
        if let Some(model) = model {
            self.set_model(model);
        }
        self.temperature = temperature;
        self.reasoning_effort = reasoning_effort;
        self
    }

    fn build_body(&self, request: &CompletionRequest, stream: bool) -> (Value, ToolNameMap) {
        let name_map = build_tool_name_map(&request.tools);
        let requested = request
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| self.model());
        let mut normalized = request.clone();
        normalized.model = None;
        let mut body = to_openai_request(&requested, &normalized, &name_map);

        if let Some(temperature) = self.temperature {
            body["temperature"] = json!(temperature);
        }
        let effort = self
            .reasoning_effort
            .as_deref()
            .or(request.reasoning.as_deref());
        if let Some(effort) = effort {
            body["reasoning"] = match effort {
                "off" | "none" | "disabled" => json!({ "enabled": false }),
                other => json!({ "effort": other }),
            };
        }
        if stream {
            body["stream"] = json!(true);
            body["stream_options"] = json!({ "include_usage": true });
        }
        (body, name_map)
    }

    async fn send(
        &self,
        request: &CompletionRequest,
        stream: bool,
    ) -> ProviderResult<(reqwest::Response, ToolNameMap, RouteCandidate)> {
        let (mut body, name_map) = self.build_body(request, stream);
        let candidates = self
            .service
            .candidates_for(&body)
            .await
            .map_err(map_route_error)?;
        let reasoning = body.get("reasoning").cloned();
        let mut attempted = 0usize;
        let mut last_error: Option<ProviderError> = None;

        for candidate in candidates {
            attempted += 1;
            match self
                .attempt_candidate(&mut body, &candidate, reasoning.as_ref())
                .await?
            {
                CandidateAttempt::Ready(response) => {
                    return Ok((response, name_map, candidate));
                }
                CandidateAttempt::Retry(error) => last_error = Some(error),
                CandidateAttempt::Skip => {}
            }
        }

        Err(last_error.unwrap_or_else(|| {
            ProviderError::Transport(format!(
                "all {attempted} attempted free candidates refused the request"
            ))
        }))
    }

    async fn attempt_candidate(
        &self,
        body: &mut Value,
        candidate: &RouteCandidate,
        reasoning: Option<&Value>,
    ) -> ProviderResult<CandidateAttempt> {
        let Some(upstream) = self.service.config.registry.get(&candidate.provider) else {
            return Err(ProviderError::Transport(format!(
                "free-router has no upstream adapter for provider '{}'",
                candidate.provider
            )));
        };
        if !upstream.may_send() {
            tracing::info!(
                candidate = %candidate.public_id,
                provider = %upstream.id,
                "skipping free candidate: remaining quota unknown or insufficient"
            );
            return Ok(CandidateAttempt::Skip);
        }
        if let Some(guard) = self.service.spend_guard.as_ref()
            && guard.has_bucket(&candidate.provider)
            && let Err(blocked) = guard.check_allowed(&candidate.provider, &candidate.upstream_id)
        {
            tracing::warn!(
                candidate = %candidate.public_id,
                provider = %candidate.provider,
                reason = %blocked,
                "skipping candidate: provider spend limit reached"
            );
            return Ok(CandidateAttempt::Retry(ProviderError::SpendLimitExceeded(
                blocked.to_string(),
            )));
        }
        let Some(url) = self.service.chat_endpoint_for(&candidate.provider) else {
            return Err(ProviderError::Transport(format!(
                "free-router cannot build an endpoint for provider '{}'",
                candidate.provider
            )));
        };
        Self::apply_reasoning(body, reasoning, upstream.accepts_reasoning_field());
        ProxyService::rewrite_model(body, &candidate.upstream_id);
        match self
            .service
            .post_chat_json(&url, upstream.bearer(), body)
            .await
        {
            Ok(response) => self.classify_candidate_response(response, candidate).await,
            Err(error) => {
                let message = error.describe();
                let cooldown = self
                    .service
                    .record_failure(&candidate.public_id, FailureKind::Transient);
                tracing::warn!(
                    candidate = %candidate.public_id,
                    provider = %candidate.provider,
                    cooldown_secs = cooldown.as_secs(),
                    error = %message,
                    "free-router upstream transport failure; trying next candidate"
                );
                Ok(CandidateAttempt::Retry(ProviderError::Transport(message)))
            }
        }
    }

    fn apply_reasoning(body: &mut Value, reasoning: Option<&Value>, accepts: bool) {
        if accepts {
            if let Some(reasoning) = reasoning {
                body["reasoning"] = reasoning.clone();
            }
        } else if let Some(object) = body.as_object_mut() {
            object.remove("reasoning");
        }
    }

    async fn classify_candidate_response(
        &self,
        response: reqwest::Response,
        candidate: &RouteCandidate,
    ) -> ProviderResult<CandidateAttempt> {
        let status = response.status();
        if status.is_success() {
            return Ok(CandidateAttempt::Ready(response));
        }
        let code = status.as_u16();
        let retry_after = parse_retry_after(response.headers());
        let detail = self.read_error_detail(response, candidate).await;
        let detail = crate::redact_http::text(&detail);
        let clipped: String = detail.chars().take(2_000).collect();
        let error = map_status(code, detail, &[402]);
        if self.service.should_fail_over(code, &clipped) {
            let kind = classify_failure_kind(code, &clipped, retry_after);
            let cooldown = self.service.record_failure(&candidate.public_id, kind);
            tracing::warn!(
                candidate = %candidate.public_id,
                provider = %candidate.provider,
                status = code,
                cooldown_secs = cooldown.as_secs(),
                body = %clipped,
                "free-router upstream refusal; cooling down candidate"
            );
            Ok(CandidateAttempt::Retry(error))
        } else {
            tracing::warn!(
                candidate = %candidate.public_id,
                provider = %candidate.provider,
                status = code,
                body = %clipped,
                "free-router upstream refusal"
            );
            Err(error)
        }
    }

    async fn read_error_detail(
        &self,
        response: reqwest::Response,
        candidate: &RouteCandidate,
    ) -> String {
        match read_capped(response, "upstream error", MAX_ERROR_BODY).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(error) => {
                tracing::warn!(
                    candidate = %candidate.public_id,
                    error = %error,
                    "unreadable free-router upstream error body"
                );
                String::new()
            }
        }
    }
}

#[async_trait]
impl Provider for FreeRouterProvider {
    fn model(&self) -> String {
        self.model.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_model(&self, model: String) {
        let model = model.trim();
        if model.is_empty() {
            return;
        }
        *self.model.write().unwrap_or_else(|e| e.into_inner()) = model.to_string();
    }

    async fn list_models(&self) -> ProviderResult<Vec<String>> {
        self.service
            .resolver
            .current()
            .await
            .map(|resolution| resolution.ranked_ids())
            .map_err(|error| {
                ProviderError::Transport(format!(
                    "free-router ranking unavailable: {}",
                    crate::redact_http::text(&error)
                ))
            })
    }

    async fn complete(&self, request: CompletionRequest) -> ProviderResult<CompletionResponse> {
        let fallback_in = liberado_provider::spend::estimate_request_tokens(&request);
        let (response, name_map, candidate) = self.send(&request, false).await?;
        let value: Value = match response.json().await {
            Ok(v) => v,
            Err(error) => {
                self.service
                    .record_failure(&candidate.public_id, FailureKind::Transient);
                return Err(ProviderError::Transport(format!(
                    "malformed response body: {}",
                    crate::redact_http::transport(error)
                )));
            }
        };
        match from_openai_response(&value, &name_map) {
            Ok(parsed) => {
                self.service.record_success(&candidate.public_id);
                record_free_proxy_spend(
                    &self.service.spend_guard,
                    &candidate,
                    fallback_in,
                    &parsed,
                );
                Ok(parsed)
            }
            Err(error) => {
                self.service
                    .record_failure(&candidate.public_id, FailureKind::Transient);
                Err(error)
            }
        }
    }

    async fn complete_stream(
        &self,
        request: CompletionRequest,
    ) -> ProviderResult<CompletionStream> {
        let fallback_in = liberado_provider::spend::estimate_request_tokens(&request);
        let (response, name_map, candidate) = self.send(&request, true).await?;
        // Streaming hands response ownership to the caller's SSE consumer; promote on accepted
        // stream headers (bounded by the 180s sticky window).
        self.service.record_success(&candidate.public_id);
        let stream = stream_sse_response(response, name_map);
        let Some(guard) = self
            .service
            .spend_guard
            .as_ref()
            .filter(|g| g.has_bucket(&candidate.provider))
            .cloned()
        else {
            return Ok(stream);
        };
        let mut recorded = false;
        let mapped = stream.map(move |item| {
            if let Ok(StreamItem::Done(resp)) = &item
                && !recorded
            {
                recorded = true;
                record_free_proxy_spend(&Some(Arc::clone(&guard)), &candidate, fallback_in, resp);
            }
            item
        });
        Ok(Box::pin(mapped))
    }
}

fn record_free_proxy_spend(
    guard: &Option<Arc<SpendGuard>>,
    candidate: &RouteCandidate,
    fallback_in: u32,
    resp: &CompletionResponse,
) {
    let Some(guard) = guard.as_ref().filter(|g| g.has_bucket(&candidate.provider)) else {
        return;
    };
    let (prompt, cached, completion) = match resp.usage {
        Some(u) => (
            u.prompt_tokens,
            u.cached_prompt_tokens.unwrap_or(0),
            u.completion_tokens,
        ),
        None => (fallback_in, 0, 1),
    };
    guard.record_usage(
        &candidate.provider,
        &candidate.upstream_id,
        prompt,
        cached,
        completion,
    );
}

fn map_route_error(error: RouteError) -> ProviderError {
    match error {
        RouteError::NotFree { .. } => ProviderError::InvalidRequest(error.to_string()),
        RouteError::Resolve(_) => ProviderError::Transport(format!(
            "free-router ranking unavailable: {}",
            crate::redact_http::text(&error)
        )),
    }
}

fn model_from_lookup(
    model_env: Option<&str>,
    default_model: &str,
    lookup: &impl Fn(&str) -> Option<String>,
) -> String {
    let from_env = model_env
        .and_then(lookup)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    from_env.unwrap_or_else(|| normalize_model(default_model))
}

fn normalize_model(model: &str) -> String {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        "auto".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
