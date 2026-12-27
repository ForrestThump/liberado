use std::sync::{Arc, Mutex};
use std::time::Duration;

use liberado_provider::openai_compat::ToolNameMap;
use liberado_provider::{CompletionRequest, Message, Provider, ProviderError};
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::*;
use crate::free::FreeModel;
use crate::providers;
use crate::rank::ModelScores;
use crate::resolver::{CodingBenchmarkSource, FreeModelDiscovery, ScrapeRankingSource};
use crate::service::{DEFAULT_ATTEMPT_TIMEOUT, ProxyConfig};

struct FixedDiscovery(Vec<FreeModel>);
#[async_trait::async_trait]
impl FreeModelDiscovery for FixedDiscovery {
    async fn discover(&self) -> Result<Vec<FreeModel>, String> {
        Ok(self.0.clone())
    }
}

struct FailingBenchmarks;
#[async_trait::async_trait]
impl CodingBenchmarkSource for FailingBenchmarks {
    async fn coding_benchmark_rows(&self) -> Result<Vec<(String, ModelScores)>, String> {
        Err("unavailable".into())
    }
}

struct EmptyScrapes;
#[async_trait::async_trait]
impl ScrapeRankingSource for EmptyScrapes {
    async fn scraped_leaderboard_rows(&self) -> Vec<(String, ModelScores)> {
        Vec::new()
    }
}

fn fm(id: &str) -> FreeModel {
    FreeModel::fixture(id, 100_000, true).with_provider("test")
}

fn fixed_resolver() -> Arc<BestFreeModelResolver> {
    Arc::new(BestFreeModelResolver::new(
        Arc::new(FixedDiscovery(vec![fm("best/m"), fm("second/m")])),
        Arc::new(FailingBenchmarks),
        Arc::new(EmptyScrapes),
        Duration::from_secs(3600),
    ))
}

fn provider_at(base: String, max_attempts: u32) -> FreeRouterProvider {
    let service = ProxyService::new(
        fixed_resolver(),
        ProxyConfig::single(format!("{base}/api/v1"), "sk-key", max_attempts),
    );
    FreeRouterProvider::from_service(service, "auto")
}

fn provider_using(upstream: providers::Upstream, max_attempts: u32) -> FreeRouterProvider {
    let service = ProxyService::new(
        fixed_resolver(),
        ProxyConfig {
            max_attempts,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            registry: providers::UpstreamRegistry::from_upstreams([upstream]),
        },
    );
    FreeRouterProvider::from_service(service, "auto")
}

fn completion(content: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{ "message": { "role": "assistant", "content": content } }]
    }))
}

struct Capture(Arc<Mutex<Vec<Value>>>);
impl Respond for Capture {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).expect("json body");
        self.0.lock().unwrap().push(body);
        completion("ok")
    }
}

fn one_turn() -> CompletionRequest {
    CompletionRequest::new(vec![Message::user("hi")])
}

#[tokio::test]
async fn auto_routes_to_best_ranked_free_model_and_clears_request_model() {
    let server = MockServer::start().await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(Capture(Arc::clone(&bodies)))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let response = provider
        .complete(one_turn().with_model(Some("auto".into())))
        .await
        .expect("completion");
    assert_eq!(response.content.as_deref(), Some("ok"));
    let bodies = bodies.lock().unwrap();
    assert_eq!(bodies[0]["model"], json!("best/m"));
}

#[tokio::test]
async fn an_explicit_free_model_is_honoured_alone() {
    let server = MockServer::start().await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(Capture(Arc::clone(&bodies)))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    provider
        .complete(one_turn().with_model(Some("test/second/m".into())))
        .await
        .expect("completion");
    assert_eq!(bodies.lock().unwrap()[0]["model"], json!("second/m"));
}

#[tokio::test]
async fn a_paid_or_unknown_model_is_rejected_without_calling_upstream() {
    let server = MockServer::start().await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(Capture(Arc::clone(&bodies)))
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let error = provider
        .complete(one_turn().with_model(Some("openai/gpt-4o".into())))
        .await
        .expect_err("paid model must be refused");
    assert!(
        matches!(error, ProviderError::InvalidRequest(_)),
        "{error:?}"
    );
    assert!(error.to_string().contains("openai/gpt-4o"), "{error}");
    assert!(
        bodies.lock().unwrap().is_empty(),
        "upstream must not be called"
    );
}

#[tokio::test]
async fn candidate_refusal_walks_down_the_ranking_until_one_succeeds() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(ResponseTemplate::new(429).set_body_string("rate limited"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "second/m" })))
        .respond_with(completion("from second"))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let response = provider
        .complete(one_turn())
        .await
        .expect("failover succeeds");
    assert_eq!(response.content.as_deref(), Some("from second"));
}

#[tokio::test]
async fn a_payload_400_does_not_spend_another_candidate() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(ResponseTemplate::new(400).set_body_string("'messages' must be an array"))
        .expect(1)
        .mount(&server)
        .await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "second/m" })))
        .respond_with(Capture(Arc::clone(&bodies)))
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let error = provider
        .complete(one_turn())
        .await
        .expect_err("payload error is fatal");
    assert!(
        matches!(error, ProviderError::InvalidRequest(_)),
        "{error:?}"
    );
    assert!(
        bodies.lock().unwrap().is_empty(),
        "second candidate must not be called"
    );
}

#[tokio::test]
async fn provider_reported_400_walks_to_the_next_candidate() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"provider_name":"Nvidia"}}}"#,
        ))
        .expect(1)
        .mount(&server)
        .await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "second/m" })))
        .respond_with(Capture(Arc::clone(&bodies)))
        .expect(1)
        .mount(&server)
        .await;

    let response = provider_at(server.uri(), 2)
        .complete(one_turn())
        .await
        .expect("provider-side 400 fails over");
    assert_eq!(response.content.as_deref(), Some("ok"));
    assert_eq!(bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn reasoning_is_omitted_for_an_upstream_that_rejects_it() {
    let server = MockServer::start().await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(Capture(Arc::clone(&bodies)))
        .expect(1)
        .mount(&server)
        .await;
    let mut upstream = providers::Upstream::new_for_tests(
        "test",
        format!("{}/api/v1", server.uri()),
        "sk-key",
        providers::BillingKind::RateLimitedFree,
    );
    upstream.reasoning_field = false;

    provider_using(upstream, 2)
        .with_reasoning_effort(Some("high".into()))
        .complete(one_turn())
        .await
        .expect("completion");
    let bodies = bodies.lock().unwrap();
    assert!(bodies[0].get("reasoning").is_none(), "{}", bodies[0]);
}

#[tokio::test]
async fn exhausted_candidates_return_the_last_candidate_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429).set_body_string("rate limited"))
        .expect(2)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let error = provider
        .complete(one_turn())
        .await
        .expect_err("all refused");
    assert!(matches!(error, ProviderError::RateLimited), "{error:?}");
}

#[tokio::test]
async fn tuning_and_model_default_reach_the_upstream_body() {
    let server = MockServer::start().await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(Capture(Arc::clone(&bodies)))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2).with_overrides(
        Some("test/second/m".into()),
        Some(0.25),
        Some("high".into()),
    );
    provider
        .complete(
            one_turn()
                .with_temperature(0.9)
                .with_reasoning(Some("low".into())),
        )
        .await
        .expect("completion");
    let body = &bodies.lock().unwrap()[0];
    assert_eq!(body["model"], json!("second/m"));
    assert_eq!(body["temperature"], json!(0.25));
    assert_eq!(body["reasoning"], json!({ "effort": "high" }));
}

#[tokio::test]
async fn reasoning_off_disables_thinking() {
    let server = MockServer::start().await;
    let bodies = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .respond_with(Capture(Arc::clone(&bodies)))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2).with_reasoning_effort(Some("off".into()));
    provider.complete(one_turn()).await.expect("completion");
    assert_eq!(
        bodies.lock().unwrap()[0]["reasoning"],
        json!({ "enabled": false })
    );
}

#[tokio::test]
async fn blank_set_model_is_ignored() {
    let server = MockServer::start().await;
    let provider = provider_at(server.uri(), 2);
    provider.set_model("  ".into());
    assert_eq!(provider.model(), "auto");
}

#[test]
fn from_lookup_requires_a_usable_provider_key() {
    let error = FreeRouterProvider::from_lookup(None, "auto", |_| None)
        .err()
        .expect("no keys is a hard error");
    let rendered = error.to_string();
    assert!(
        rendered.contains("no usable free-provider API key"),
        "{rendered}"
    );
    assert!(rendered.contains("OPENROUTER_API_KEY"), "{rendered}");
}

#[test]
fn cloudflare_only_is_not_a_usable_free_router_key() {
    let lookup = |key: &str| match key {
        "CLOUDFLARE_WORKERS_API_KEY" => Some("cf".into()),
        "CLOUDFLARE_ACCOUNT_ID" => Some("acct".into()),
        _ => None,
    };
    assert!(!providers::has_usable_upstream(lookup));
    assert!(FreeRouterProvider::from_lookup(None, "auto", lookup).is_err());
}

#[test]
fn from_lookup_uses_model_env_override_when_set() {
    let lookup = |key: &str| match key {
        "GROQ_API_KEY" => Some("gsk-test".into()),
        "LABEL_MODEL" => Some("  groq/llama-3.1-8b-instant  ".into()),
        _ => None,
    };
    let provider = FreeRouterProvider::from_lookup(Some("LABEL_MODEL"), "auto", lookup)
        .expect("groq key is usable");
    assert_eq!(provider.model(), "groq/llama-3.1-8b-instant");
}

#[tokio::test]
async fn list_models_preserves_ranked_order() {
    let server = MockServer::start().await;
    let provider = provider_at(server.uri(), 2);
    assert_eq!(
        provider.list_models().await.expect("ranked"),
        vec!["test/best/m".to_string(), "test/second/m".to_string()]
    );
}

#[tokio::test]
async fn rate_limited_candidate_is_skipped_on_the_next_turn_and_winner_stays_sticky() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "120")
                .set_body_string("rate limited"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "second/m" })))
        .respond_with(completion("from second"))
        .expect(2)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let first = provider.complete(one_turn()).await.expect("turn 1");
    let second = provider.complete(one_turn()).await.expect("turn 2");
    assert_eq!(first.content.as_deref(), Some("from second"));
    assert_eq!(second.content.as_deref(), Some("from second"));
}

#[tokio::test]
async fn payload_400_does_not_cool_down_the_candidate() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(ResponseTemplate::new(400).set_body_string("'messages' must be an array"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(completion("best still healthy"))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    let _ = provider
        .complete(one_turn())
        .await
        .expect_err("payload 400 fails");
    let reply = provider
        .complete(one_turn())
        .await
        .expect("best/m must not be cooled by a payload 400");
    assert_eq!(reply.content.as_deref(), Some("best still healthy"));
}

#[tokio::test]
async fn header_timeout_fails_over_and_cools_down_stalled_candidate() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(completion("too slow").set_delay(Duration::from_secs(2)))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "second/m" })))
        .respond_with(completion("fast second"))
        .expect(2)
        .mount(&server)
        .await;

    let mut config = ProxyConfig::single(format!("{}/api/v1", server.uri()), "sk-key", 2);
    config.attempt_timeout = Duration::from_millis(150);
    let provider =
        FreeRouterProvider::from_service(ProxyService::new(fixed_resolver(), config), "auto");

    let turn1 = provider.complete(one_turn()).await.expect("turn 1");
    let turn2 = provider.complete(one_turn()).await.expect("turn 2");
    assert_eq!(turn1.content.as_deref(), Some("fast second"));
    assert_eq!(turn2.content.as_deref(), Some("fast second"));
}

#[tokio::test]
async fn malformed_body_after_200_cools_candidate_instead_of_making_it_sticky() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "best/m" })))
        .respond_with(ResponseTemplate::new(200).set_body_string("{truncated"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/chat/completions"))
        .and(body_partial_json(json!({ "model": "second/m" })))
        .respond_with(completion("healthy second"))
        .expect(1)
        .mount(&server)
        .await;

    let provider = provider_at(server.uri(), 2);
    assert!(provider.complete(one_turn()).await.is_err());
    let turn2 = provider
        .complete(one_turn())
        .await
        .expect("second/m must lead after best/m failed body decode");
    assert_eq!(turn2.content.as_deref(), Some("healthy second"));
}

#[tokio::test]
async fn spend_guard_skips_capped_gemini_candidate_and_falls_over_to_free_provider() {
    let gemini_server = MockServer::start().await;
    let groq_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/v1beta/openai/chat/completions"))
        .respond_with(completion("should not call capped gemini"))
        .expect(0)
        .mount(&gemini_server)
        .await;
    Mock::given(method("POST"))
        .and(path("/openai/v1/chat/completions"))
        .respond_with(completion("from groq"))
        .expect(1)
        .mount(&groq_server)
        .await;

    let guard = Arc::new(liberado_provider::SpendGuard::new_utc(
        vec![liberado_provider::SpendBucketRule {
            bucket: "gemini".into(),
            monthly_limit_usd: 0.01,
            reset_day: 25,
            safety_multiplier: 1.0,
        }],
        liberado_provider::PricingCatalog::default(),
        None,
    ));
    // Exhaust the $0.01 gemini bucket before the turn.
    guard.record_usage("gemini", "gemini-decision-2", 100_000, 0, 0);

    let first = FreeModel::fixture("gemini-2.5-flash", 1_000_000, true).with_provider("gemini");
    let second = FreeModel::fixture("llama-3.1-8b-instant", 64_000, true).with_provider("groq");
    let resolver = Arc::new(BestFreeModelResolver::new(
        Arc::new(FixedDiscovery(vec![first, second])),
        Arc::new(FailingBenchmarks),
        Arc::new(EmptyScrapes),
        Duration::from_secs(3600),
    ));
    let config = ProxyConfig {
        max_attempts: 3,
        attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
        registry: providers::UpstreamRegistry::from_upstreams([
            providers::Upstream::new_for_tests(
                "gemini",
                format!("{}/v1beta/openai", gemini_server.uri()),
                "gm-key",
                providers::BillingKind::RateLimitedFree,
            ),
            providers::Upstream::new_for_tests(
                "groq",
                format!("{}/openai/v1", groq_server.uri()),
                "gq-key",
                providers::BillingKind::RateLimitedFree,
            ),
        ]),
    };
    let provider = FreeRouterProvider::from_service(ProxyService::new(resolver, config), "auto")
        .with_spend_guard(guard);

    let reply = provider
        .complete(one_turn())
        .await
        .expect("must skip capped gemini and serve groq");
    assert_eq!(reply.content.as_deref(), Some("from groq"));
}

#[allow(dead_code)]
fn _name_map_is_same_shape(_: ToolNameMap) {}
