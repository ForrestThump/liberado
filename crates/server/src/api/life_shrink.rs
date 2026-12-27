//! One-tap micro-step starter (`POST /api/life/shrink`) and reminder quick actions
//! (`POST /api/life/reminders/{id}/complete`, `POST /api/life/reminders/{id}/tomorrow`).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use liberado_common::UtcStamp;
use liberado_provider::{CompletionRequest, Message};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::state::AppState;

use super::outbox_action::minutes_until_tomorrow_morning;
use super::outbox_apply::{apply_complete, apply_snooze};

const SHRINK_SYSTEM_PROMPT: &str = "You turn one overwhelming task or reminder into a single \
concrete physical first action that takes under 2 minutes. Reply with ONE short imperative \
sentence only — no preamble, no bullet list, no encouragement filler.";

#[derive(Debug, Deserialize)]
pub struct ShrinkRequest {
    pub text: String,
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShrinkResponse {
    pub first_step: String,
    pub estimated_minutes: u8,
    pub source: String,
}

/// Return one concrete <2-minute physical starter step for a task or reminder.
/// Uses the configured LLM when available and falls back deterministically when offline.
pub async fn life_shrink_task(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ShrinkRequest>,
) -> Response {
    let text = req.text.trim();
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "text must not be empty" })),
        )
            .into_response();
    }
    let response = compute_first_step(&state, text, req.context.as_deref()).await;
    (StatusCode::OK, Json(response)).into_response()
}

/// Complete or dismiss a pending reminder from authenticated surfaces (e.g. `/today`).
pub async fn life_complete_reminder(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Response {
    match apply_complete(&state, id, "life_api").await {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true, "id": id }))).into_response(),
        Err(err) => err.into_response(),
    }
}

/// Snooze a pending reminder until 09:00 tomorrow morning in `topology.timezone`.
pub async fn life_tomorrow_reminder(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Response {
    let minutes = minutes_until_tomorrow_morning(UtcStamp::now(), &state.config.topology.timezone);
    match apply_snooze(&state, id, minutes, "life_api").await {
        Ok(notice) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "id": id, "minutes": minutes, "notice": notice })),
        )
            .into_response(),
        Err(err) => err.into_response(),
    }
}

async fn shrink_with_provider(
    provider: &dyn liberado_provider::Provider,
    user_prompt: &str,
) -> Option<String> {
    let mut req = CompletionRequest::new(vec![
        Message::system(SHRINK_SYSTEM_PROMPT),
        Message::user(user_prompt),
    ]);
    req.max_tokens = Some(512);
    req.temperature = Some(0.2);
    provider
        .complete(req)
        .await
        .ok()
        .and_then(|resp| resp.content.as_deref().and_then(clean_single_step))
}

async fn compute_first_step(state: &AppState, text: &str, context: Option<&str>) -> ShrinkResponse {
    let user_prompt = match context.map(str::trim).filter(|c| !c.is_empty()) {
        Some(ctx) => format!("Item: {text}\nContext: {ctx}"),
        None => format!("Item: {text}"),
    };
    if let Some(utility) = state.utility_provider.as_ref()
        && let Some(step) = shrink_with_provider(utility.as_ref(), &user_prompt).await
    {
        return ShrinkResponse {
            first_step: step,
            estimated_minutes: 2,
            source: "utility".into(),
        };
    }
    let primary_is_distinct = match (state.utility_provider.as_ref(), state.provider.as_ref()) {
        (Some(u), Some(p)) => !Arc::ptr_eq(u, p),
        (None, Some(_)) => true,
        _ => false,
    };
    if primary_is_distinct
        && let Some(provider) = state.provider.as_ref()
        && let Some(step) = shrink_with_provider(provider.as_ref(), &user_prompt).await
    {
        return ShrinkResponse {
            first_step: step,
            estimated_minutes: 2,
            source: "llm".into(),
        };
    }
    ShrinkResponse {
        first_step: local_micro_step(text),
        estimated_minutes: 2,
        source: "local".into(),
    }
}

fn clean_single_step(raw: &str) -> Option<String> {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())?
        .trim_start_matches(['-', '*', '•', '1', '.', ' '])
        .trim();
    if line.is_empty() {
        return None;
    }
    Some(line.chars().take(240).collect())
}

/// Deterministic offline fallback so "Shrink it" always returns an immediate 2-minute physical step.
pub(crate) fn local_micro_step(text: &str) -> String {
    let clean = text.trim();
    let lower = clean.to_ascii_lowercase();
    if lower.starts_with("call ") || lower.starts_with("phone ") {
        return format!("Find the phone number for '{clean}' and leave it open on your screen.");
    }
    if lower.starts_with("email ") || lower.starts_with("reply ") || lower.starts_with("message ") {
        return format!("Open a blank draft for '{clean}' and write only the first sentence.");
    }
    if lower.starts_with("pay ") || lower.contains("bill") || lower.contains("invoice") {
        return format!("Open the payment site for '{clean}' and sign in.");
    }
    if lower.starts_with("clean ") || lower.starts_with("tidy ") || lower.starts_with("organize ") {
        return format!("Set a 2-minute timer and put away just 3 items for '{clean}'.");
    }
    format!("Open what you need for '{clean}' and do only the first 2 minutes.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use liberado_provider::{CompletionResponse, MockProvider};
    use tower::ServiceExt;

    #[test]
    fn local_micro_step_tailors_common_action_verbs() {
        assert!(local_micro_step("Call dentist").contains("phone number"));
        assert!(local_micro_step("Email Alex about schedule").contains("blank draft"));
        assert!(local_micro_step("Pay electric bill").contains("payment site"));
        assert!(local_micro_step("Clean kitchen counters").contains("3 items"));
        assert!(local_micro_step("Prepare quarterly report").contains("first 2 minutes"));
    }

    #[tokio::test]
    async fn shrink_endpoint_uses_provider_and_falls_back_locally() {
        let mock = Arc::new(MockProvider::new("mock-fast"));
        mock.push(CompletionResponse::text(
            "Open the dental clinic contact card and tap the number.",
        ));
        let mut state = AppState::inert_for_test(Default::default());
        state.provider = Some(mock);
        let app = axum::Router::new()
            .route("/api/life/shrink", axum::routing::post(life_shrink_task))
            .with_state(Arc::new(state));

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/life/shrink")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"Call dentist"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed: ShrinkResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed.source, "llm");
        assert!(parsed.first_step.contains("dental clinic"));

        // Without provider, falls back cleanly to local micro-step.
        let offline_state = AppState::inert_for_test(Default::default());
        let offline_app = axum::Router::new()
            .route("/api/life/shrink", axum::routing::post(life_shrink_task))
            .with_state(Arc::new(offline_state));
        let resp2 = offline_app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/life/shrink")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"Pay electric bill"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let bytes2 = axum::body::to_bytes(resp2.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed2: ShrinkResponse = serde_json::from_slice(&bytes2).unwrap();
        assert_eq!(parsed2.source, "local");
        assert!(parsed2.first_step.contains("payment site"));

        // When utility_provider is configured, shrink prefers it over primary.
        let util = Arc::new(MockProvider::new("ultra-cheap-flash"));
        util.push(CompletionResponse::text("Open the clinic contact card."));
        let mut util_state = AppState::inert_for_test(Default::default());
        util_state.utility_provider = Some(util);
        let util_app = axum::Router::new()
            .route("/api/life/shrink", axum::routing::post(life_shrink_task))
            .with_state(Arc::new(util_state));
        let resp3 = util_app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/life/shrink")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"Call dentist"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp3.status(), StatusCode::OK);
        let bytes3 = axum::body::to_bytes(resp3.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed3: ShrinkResponse = serde_json::from_slice(&bytes3).unwrap();
        assert_eq!(parsed3.source, "utility");
        assert_eq!(parsed3.first_step, "Open the clinic contact card.");
    }
}
