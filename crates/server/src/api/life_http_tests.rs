//! Integration tests for `/api/life/*` and Streamable HTTP `/mcp/life` through the production
//! `build_app_router` authentication bands.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use liberado_config::LifeConfig;
use liberado_life::LifeService;
use liberado_outbox::Outbox;
use liberado_session_store::SessionStore;
use liberado_vault::Vault;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::auth::{ApiAuth, ApiGuard};
use crate::state::AppState;

const HUMAN: &str = "test-life-human-0000000000";
const GROK_CLIENT: &str = "test-life-grok-client-1111";

async fn life_router() -> (tempfile::TempDir, Router) {
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(SessionStore::open(dir.path().join("sessions")).await);
    let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
    let vault = Vault::open("life-http-test", dir.path().join("vault"))
        .await
        .unwrap();
    let life = Arc::new(LifeService::new(
        vault,
        Some(outbox.clone()),
        LifeConfig::default(),
        "America/Chicago",
    ));
    let mut state = AppState::for_test(sessions, None, dir.path().to_path_buf());
    state.outbox = Some(outbox);
    state.life = Some(life);
    let guard = ApiGuard::with_auth(ApiAuth::from_values(
        Some(HUMAN),
        &[("grok-bot", GROK_CLIENT)],
    ));
    let app = crate::build_app_router(&Arc::new(state), &guard);
    (dir, app)
}

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    let req = match body {
        Some(val) => builder
            .header("content-type", "application/json")
            .body(Body::from(val.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 512 * 1024)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

#[tokio::test]
async fn life_rest_and_mcp_require_auth_and_allow_client_tokens_without_owner_escalation() {
    let (_dir, app) = life_router().await;

    // Unauthenticated callers are refused on both REST and Streamable HTTP MCP.
    let (s1, _) = send_json(&app, "GET", "/api/life/tasks", None, None).await;
    assert_eq!(s1, StatusCode::UNAUTHORIZED);
    let (s2, _) = send_json(
        &app,
        "POST",
        "/mcp/life",
        None,
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})),
    )
    .await;
    assert_eq!(s2, StatusCode::UNAUTHORIZED);

    // Client token (e.g. Grok Bot) can use /api/life/* and /mcp/life, but NOT owner-only /api/outbox.
    let (outbox_status, _) = send_json(&app, "GET", "/api/outbox", Some(GROK_CLIENT), None).await;
    assert_eq!(outbox_status, StatusCode::FORBIDDEN);

    let (init_status, init_body) = send_json(
        &app,
        "POST",
        "/mcp/life",
        Some(GROK_CLIENT),
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})),
    )
    .await;
    assert_eq!(init_status, StatusCode::OK);
    assert_eq!(init_body["result"]["serverInfo"]["name"], "liberado-life");

    let (list_status, list_body) = send_json(
        &app,
        "POST",
        "/mcp/life",
        Some(GROK_CLIENT),
        Some(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})),
    )
    .await;
    assert_eq!(list_status, StatusCode::OK);
    assert_eq!(list_body["result"]["tools"].as_array().unwrap().len(), 13);

    // Create task via Streamable HTTP MCP, then read + complete via REST API.
    let (call_status, call_body) = send_json(
        &app,
        "POST",
        "/mcp/life",
        Some(GROK_CLIENT),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "life_create_task",
                "arguments": {
                    "text": "Buy coffee beans",
                    "due_date": "2026-12-02",
                    "idempotency_key": "coffee-1"
                }
            }
        })),
    )
    .await;
    assert_eq!(call_status, StatusCode::OK);
    assert_eq!(call_body["result"]["isError"], false);
    let task_id = call_body["result"]["structuredContent"]["task"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (rest_tasks_status, rest_tasks) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=open",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(rest_tasks_status, StatusCode::OK);
    assert_eq!(rest_tasks.as_array().unwrap().len(), 1);
    assert_eq!(rest_tasks[0]["id"], task_id);

    let (done_status, done_body) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/complete"),
        Some(GROK_CLIENT),
        Some(json!({})),
    )
    .await;
    assert_eq!(done_status, StatusCode::OK);
    assert_eq!(done_body["already_completed"], false);

    // GET /mcp/life returns 405; DELETE /mcp/life returns 204.
    let (get_mcp, _) = send_json(&app, "GET", "/mcp/life", Some(GROK_CLIENT), None).await;
    assert_eq!(get_mcp, StatusCode::METHOD_NOT_ALLOWED);
    let (del_mcp, _) = send_json(&app, "DELETE", "/mcp/life", Some(GROK_CLIENT), None).await;
    assert_eq!(del_mcp, StatusCode::NO_CONTENT);
}
