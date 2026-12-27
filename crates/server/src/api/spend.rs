//! `GET /api/spend` — live monthly API spend-limit status for every configured bucket.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use liberado_provider::SpendBucketStatus;
use serde::Serialize;

use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct SpendStatusResponse {
    pub buckets: Vec<SpendBucketStatus>,
}

/// Return current cycle spend, limit, remaining budget, and next reset date for every
/// configured `[[spend_limits]]` bucket.
pub async fn spend_status(State(state): State<Arc<AppState>>) -> Json<SpendStatusResponse> {
    let buckets = state
        .spend_guard
        .as_ref()
        .map(|g| g.statuses())
        .unwrap_or_default();
    Json(SpendStatusResponse { buckets })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use liberado_provider::{PricingCatalog, SpendBucketRule, SpendGuard};
    use tower::ServiceExt;

    #[tokio::test]
    async fn spend_endpoint_returns_configured_bucket_status() {
        let guard = Arc::new(SpendGuard::new_utc(
            vec![SpendBucketRule {
                bucket: "gemini".into(),
                monthly_limit_usd: 9.50,
                reset_day: 25,
                safety_multiplier: 1.0,
            }],
            PricingCatalog::default(),
            None,
        ));
        guard.record_usage("gemini", "gemini-decision-2", 500_000, 0, 0);

        let dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(liberado_session_store::SessionStore::open(dir.path()).await);
        let mut state = crate::state::AppState::for_test(sessions, None, dir.path().to_path_buf());
        state.spend_guard = Some(guard);
        let app = axum::Router::new()
            .route("/api/spend", axum::routing::get(spend_status))
            .with_state(Arc::new(state));

        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/spend")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let buckets = body["buckets"].as_array().expect("buckets array");
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0]["provider"], "gemini");
        assert_eq!(buckets[0]["limit_usd"], 9.5);
        assert_eq!(buckets[0]["reset_day"], 25);
        assert_eq!(buckets[0]["spent_usd"], 0.05);
        assert_eq!(buckets[0]["blocked"], false);
    }
}
