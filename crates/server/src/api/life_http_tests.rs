//! Integration tests for `/api/life/*` and Streamable HTTP `/mcp/life` through the production
//! `build_app_router` authentication bands.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use liberado_config::LifeConfig;
use liberado_life::{LifeError, LifeService};
use liberado_outbox::Outbox;
use liberado_session_store::SessionStore;
use liberado_vault::Vault;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::api::life::life_err_response;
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
    assert_eq!(list_body["result"]["tools"].as_array().unwrap().len(), 22);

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

#[tokio::test]
async fn life_rest_endpoints_cover_all_five_domains_and_error_responses() {
    let (_dir, app) = life_router().await;

    // 1. Tasks: create, snooze, list, complete + error branch
    let (st, created) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({ "text": "File taxes", "due_date": "2026-12-10" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let task_id = created["task"]["id"].as_str().unwrap().to_string();

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({ "text": "   " })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, snoozed) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/snooze"),
        Some(GROK_CLIENT),
        Some(json!({ "due_date": "2026-12-12" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(snoozed["due_date"], "2026-12-12");

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/tasks/lib-missing99/snooze",
        Some(HUMAN),
        Some(json!({ "due_date": "2026-12-12" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Reminders: create, list, snooze + error branch
    let (st, rem) = send_json(
        &app,
        "POST",
        "/api/life/reminders",
        Some(HUMAN),
        Some(json!({
            "title": "Take meds",
            "due_at": "2026-12-10T14:00:00Z",
            "channel": "telegram",
            "target": "chat-1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let rem_id = rem["id"].as_i64().unwrap();

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/reminders",
        Some(HUMAN),
        Some(json!({ "title": "Bad time", "due_at": "not-a-timestamp" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, rems) = send_json(&app, "GET", "/api/life/reminders", Some(HUMAN), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!rems["reminders"].as_array().unwrap().is_empty());

    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/life/reminders/{rem_id}/snooze"),
        Some(HUMAN),
        Some(json!({ "minutes": 30 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/reminders/999999/snooze",
        Some(HUMAN),
        Some(json!({ "minutes": 30 })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Habits: checkin, list + error branch
    let (st, checkin) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Read", "date": "2026-12-10" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(checkin["already_checked_in"], false);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "   " })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, habits) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-10",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!habits.as_array().unwrap().is_empty());

    let (st, _) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=bad-date",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Events: create, list + error branch
    let (st, ev) = send_json(
        &app,
        "POST",
        "/api/life/events",
        Some(HUMAN),
        Some(json!({ "title": "Doctor", "date": "2026-12-11", "all_day": true })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(ev["created"], true);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/events",
        Some(HUMAN),
        Some(json!({ "title": "", "date": "2026-12-11" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, evs) = send_json(
        &app,
        "GET",
        "/api/life/events?from_date=2026-12-10&days=5",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(evs.as_array().unwrap().len(), 1);

    let (st, _) = send_json(
        &app,
        "GET",
        "/api/life/events?from_date=not-a-date",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Daily note: append, read + error branch
    let (st, appended) = send_json(
        &app,
        "POST",
        "/api/life/daily/append",
        Some(HUMAN),
        Some(json!({ "text": "Walked 5k", "date": "2026-12-10", "heading": "Log" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(appended["appended"], true);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/daily/append",
        Some(HUMAN),
        Some(json!({ "text": "   " })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, daily) = send_json(
        &app,
        "GET",
        "/api/life/daily?date=2026-12-10",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(daily["content"].as_str().unwrap().contains("Walked 5k"));

    let (st, _) = send_json(
        &app,
        "GET",
        "/api/life/daily?date=not-a-date",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn life_task_list_pages_with_offset() {
    let (_dir, app) = life_router().await;
    for (text, due) in [
        ("First", "2026-12-01"),
        ("Second", "2026-12-02"),
        ("Third", "2026-12-03"),
    ] {
        let (st, _) = send_json(
            &app,
            "POST",
            "/api/life/tasks",
            Some(HUMAN),
            Some(json!({ "text": text, "due_date": due })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }

    let (st, first) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=open&limit=2&offset=0",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let first = first.as_array().unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0]["text"], "First");
    assert_eq!(first[1]["text"], "Second");

    let (st, rest) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=open&limit=2&offset=2",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rest = rest.as_array().unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0]["text"], "Third");

    let (st, past) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=open&limit=2&offset=5",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(past.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn life_reopen_clears_completion_and_a_second_call_is_already_open() {
    let (dir, app) = life_router().await;
    let (st, created) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({ "text": "Return the book", "due_date": "2026-12-04" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let task_id = created["task"]["id"].as_str().unwrap().to_string();

    let (st, open_again) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/reopen"),
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(open_again["already_open"], true);
    assert_eq!(open_again["id"], task_id);
    assert_eq!(open_again["note_path"], "Tasks/Inbox.md");

    let (st, done) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/complete"),
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(done["already_completed"], false);

    let (st, reopened) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/reopen"),
        Some(GROK_CLIENT),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reopened["id"], task_id);
    assert_eq!(reopened["note_path"], "Tasks/Inbox.md");
    assert_eq!(reopened["already_open"], false);

    let (st, second) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/reopen"),
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(second["already_open"], true);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/tasks/lib-missing99/reopen",
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, open_tasks) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=open",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(open_tasks.as_array().unwrap().len(), 1);
    assert_eq!(open_tasks[0]["status"], "open");
    assert!(open_tasks[0].get("done_date").is_none());
    assert!(!dir.path().join("vault/Tasks/Inbox.md").exists());

    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let row = outbox.get_task(&task_id).unwrap().unwrap();
    assert_eq!(row.status, "open");
    assert!(row.done_date.is_none());
    let kinds: Vec<_> = outbox
        .list_task_events(&task_id)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(kinds, vec!["create", "complete", "void"]);
}

#[tokio::test]
async fn life_archive_hides_the_task_and_a_second_call_is_already_archived() {
    let (dir, app) = life_router().await;
    let (st, created) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({ "text": "File the receipt", "due_date": "2026-12-04" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let task_id = created["task"]["id"].as_str().unwrap().to_string();
    let (st, kept) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({ "text": "Keep this open" })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let kept_id = kept["task"]["id"].as_str().unwrap().to_string();

    let (st, archived) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/archive"),
        Some(GROK_CLIENT),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(archived["id"], task_id);
    assert_eq!(archived["note_path"], "Tasks/Inbox.md");
    assert_eq!(archived["already_archived"], false);

    let (st, second) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/archive"),
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(second["already_archived"], true);

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/tasks/lib-missing99/archive",
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=archived",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for status in ["open", "all"] {
        let (st, listed) = send_json(
            &app,
            "GET",
            &format!("/api/life/tasks?status={status}"),
            Some(HUMAN),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let ids: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|task| task["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec![kept_id.as_str()]);
    }
    let (st, done) = send_json(
        &app,
        "GET",
        "/api/life/tasks?status=done",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(done.as_array().unwrap().is_empty());

    for (path, body) in [
        (format!("/api/life/tasks/{task_id}/complete"), json!({})),
        (
            format!("/api/life/tasks/{task_id}/snooze"),
            json!({ "due_date": "2026-12-20" }),
        ),
        (format!("/api/life/tasks/{task_id}/reopen"), json!({})),
    ] {
        let (st, _) = send_json(&app, "POST", &path, Some(HUMAN), Some(body)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{path}");
    }
    assert!(!dir.path().join("vault/Tasks/Inbox.md").exists());

    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let row = outbox.get_task(&task_id).unwrap().unwrap();
    assert_eq!(row.status, "archived");
    assert_eq!(row.due_date.as_deref(), Some("2026-12-04"));
    let kinds: Vec<_> = outbox
        .list_task_events(&task_id)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(kinds, vec!["create", "archive"]);
    let kept_row = outbox.get_task(&kept_id).unwrap().unwrap();
    assert_eq!(kept_row.status, "open");
}

#[tokio::test]
async fn life_patch_task_edits_fields_clears_dates_and_rejects_invalid_updates() {
    let (dir, app) = life_router().await;
    let (st, created) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({
            "text": "Draft the report",
            "due_date": "2026-12-01",
            "scheduled_date": "2026-11-29",
            "priority": "high"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let task_id = created["task"]["id"].as_str().unwrap().to_string();

    let (st, updated) = send_json(
        &app,
        "PATCH",
        &format!("/api/life/tasks/{task_id}"),
        Some(GROK_CLIENT),
        Some(json!({
            "text": "Draft the final report",
            "due_date": "2026-12-08",
            "scheduled_date": null,
            "priority": "medium"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated["task"]["id"], task_id);
    assert_eq!(updated["task"]["text"], "Draft the final report");
    assert_eq!(updated["task"]["due_date"], "2026-12-08");
    assert!(updated["task"].get("scheduled_date").is_none());
    assert_eq!(updated["task"]["priority"], "medium");

    let (st, cleared) = send_json(
        &app,
        "PATCH",
        &format!("/api/life/tasks/{task_id}"),
        Some(HUMAN),
        Some(json!({ "due_date": "", "priority": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cleared["task"]["text"], "Draft the final report");
    assert!(cleared["task"].get("due_date").is_none());
    assert!(cleared["task"].get("priority").is_none());

    for body in [
        json!({}),
        json!({ "text": "   " }),
        json!({ "due_date": "12/08/2026" }),
        json!({ "priority": "urgent" }),
    ] {
        let (st, _) = send_json(
            &app,
            "PATCH",
            &format!("/api/life/tasks/{task_id}"),
            Some(HUMAN),
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    let (st, _) = send_json(
        &app,
        "PATCH",
        "/api/life/tasks/lib-missing99",
        Some(HUMAN),
        Some(json!({ "text": "Nobody" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = send_json(
        &app,
        "POST",
        &format!("/api/life/tasks/{task_id}/archive"),
        Some(HUMAN),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &app,
        "PATCH",
        &format!("/api/life/tasks/{task_id}"),
        Some(HUMAN),
        Some(json!({ "text": "Archived edit" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let events = outbox.list_task_events(&task_id).unwrap();
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, vec!["create", "edit", "edit", "archive"]);
    assert!(events[1].provenance.contains("grok-bot"));
    assert_eq!(events[1].due_date.as_deref(), Some("2026-12-08"));
}

#[tokio::test]
async fn life_rest_endpoints_return_503_when_unavailable_and_map_errors() {
    let no_life_dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(SessionStore::open(no_life_dir.path().join("sessions")).await);
    let state = AppState::for_test(sessions, None, no_life_dir.path().to_path_buf());
    let guard = ApiGuard::with_auth(ApiAuth::from_values(Some(HUMAN), &[]));
    let no_life_app = crate::build_app_router(&Arc::new(state), &guard);
    for (method, uri, body) in [
        ("GET", "/api/life/tasks", None),
        ("POST", "/api/life/tasks", Some(json!({ "text": "x" }))),
        (
            "PATCH",
            "/api/life/tasks/lib-1",
            Some(json!({ "text": "x" })),
        ),
        ("POST", "/api/life/tasks/lib-1/complete", Some(json!({}))),
        ("POST", "/api/life/tasks/lib-1/reopen", Some(json!({}))),
        ("POST", "/api/life/tasks/lib-1/archive", Some(json!({}))),
        (
            "POST",
            "/api/life/tasks/lib-1/snooze",
            Some(json!({ "due_date": "2026-12-10" })),
        ),
        ("GET", "/api/life/reminders", None),
        (
            "POST",
            "/api/life/reminders",
            Some(json!({ "title": "x", "due_at": "2026-12-10T00:00:00Z" })),
        ),
        (
            "POST",
            "/api/life/reminders/1/snooze",
            Some(json!({ "minutes": 5 })),
        ),
        ("GET", "/api/life/habits", None),
        ("GET", "/api/life/habits/history?habit=Walk", None),
        (
            "POST",
            "/api/life/habits/checkin",
            Some(json!({ "habit": "Walk" })),
        ),
        (
            "PUT",
            "/api/life/habits/recurrence",
            Some(json!({
                "habit": "Walk",
                "recurrence": { "interval": 1, "unit": "day", "end": { "type": "never" } }
            })),
        ),
        (
            "DELETE",
            "/api/life/habits/recurrence",
            Some(json!({ "habit": "Walk" })),
        ),
        ("GET", "/api/life/events", None),
        (
            "POST",
            "/api/life/events",
            Some(json!({ "title": "x", "date": "2026-12-10" })),
        ),
        ("GET", "/api/life/daily", None),
        (
            "POST",
            "/api/life/daily/append",
            Some(json!({ "text": "x" })),
        ),
    ] {
        let (st, _) = send_json(&no_life_app, method, uri, Some(HUMAN), body).await;
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{method} {uri}");
    }

    assert_eq!(
        life_err_response(LifeError::BadRequest("a".into())).status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        life_err_response(LifeError::NotFound("b".into())).status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        life_err_response(LifeError::Conflict("c".into())).status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        life_err_response(LifeError::Unavailable("d".into())).status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        life_err_response(LifeError::Internal("e".into())).status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn habit_reminder_routes_replace_times_and_reject_bad_clocks() {
    let (_dir, app) = life_router().await;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "date": "2026-12-09" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed[0]["reminder_times"], json!([]));

    let (st, set) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["07:00", "22:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(set["times"], json!(["07:00", "22:00"]));

    let (st, replaced) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["08:15"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(replaced["times"], json!(["08:15"]));

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed[0]["reminder_times"], json!(["08:15"]));

    let (st, bad) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["7:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(bad["error"].as_str().unwrap().contains("HH:MM"));

    let (st, dup) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["07:00", "07:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(dup["error"].as_str().unwrap().contains("repeat"));

    let (st, missing) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Missing", "times": ["07:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], "habit not found");

    let (st, cleared) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": [] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cleared["times"], json!([]));
}

#[tokio::test]
async fn habit_archive_route_hides_the_row_and_unknown_is_not_found() {
    let (_dir, app) = life_router().await;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "date": "2026-12-09" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, archived) = send_json(
        &app,
        "POST",
        "/api/life/habits/archive",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(archived["status"], "archived");

    let (st, again) = send_json(
        &app,
        "POST",
        "/api/life/habits/archive",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["status"], "archived");

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(listed.as_array().unwrap().is_empty());

    let (st, gone) = send_json(
        &app,
        "POST",
        "/api/life/habits/archive",
        Some(HUMAN),
        Some(json!({ "habit": "Missing" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(gone["error"], "habit not found");

    let (st, hidden) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["07:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(hidden["error"], "habit not found");

    let (st, hidden_history) = send_json(
        &app,
        "GET",
        "/api/life/habits/history?habit=Sample",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(hidden_history["error"], "habit not found");
}

#[tokio::test]
async fn checkin_restores_an_archived_habit_and_lists_it() {
    let (_dir, app) = life_router().await;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "date": "2026-12-09" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, archived) = send_json(
        &app,
        "POST",
        "/api/life/habits/archive",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(archived["status"], "archived");

    let (st, restored) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let date = restored["date"].as_str().unwrap();

    let (st, listed) = send_json(
        &app,
        "GET",
        &format!("/api/life/habits?date={date}"),
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["habit"], "Sample");
}

#[tokio::test]
async fn habit_history_lists_one_habit_and_keeps_tasks_apart() {
    let (_dir, app) = life_router().await;

    let (open_status, _) = send_json(
        &app,
        "GET",
        "/api/life/habits/history?habit=Walk",
        None,
        None,
    )
    .await;
    assert_eq!(open_status, StatusCode::UNAUTHORIZED);

    let (task_status, _) = send_json(
        &app,
        "POST",
        "/api/life/tasks",
        Some(HUMAN),
        Some(json!({ "text": "Walk" })),
    )
    .await;
    assert_eq!(task_status, StatusCode::CREATED);

    let (missing_status, missing) = send_json(
        &app,
        "GET",
        "/api/life/habits/history?habit=Walk",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(missing_status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], "habit not found");

    let (first_status, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(GROK_CLIENT),
        Some(json!({ "habit": "Morning Walk", "date": "2026-12-02", "note": "easy" })),
    )
    .await;
    assert_eq!(first_status, StatusCode::OK);
    let (second_status, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(GROK_CLIENT),
        Some(json!({ "habit": "Morning Walk", "date": "2026-12-01" })),
    )
    .await;
    assert_eq!(second_status, StatusCode::OK);

    let (list_status, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-02",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(list_status, StatusCode::OK);
    assert_eq!(listed[0]["habit"], "Morning Walk");
    assert_eq!(listed[0]["total_checkins"], 2);

    let (day_status, day) = send_json(
        &app,
        "GET",
        "/api/life/habits/history?habit=morning%20walk&from=2026-12-01&to=2026-12-01",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(day_status, StatusCode::OK);
    assert_eq!(day["habit"], "Morning Walk");
    assert_eq!(day["completions"].as_array().unwrap().len(), 1);
    assert_eq!(day["completions"][0]["date"], "2026-12-01");
    assert!(day["completions"][0].get("note").is_none());
    assert!(
        day["completions"][0]["recorded_at"]
            .as_str()
            .unwrap()
            .contains('T')
    );

    let (span_status, span) = send_json(
        &app,
        "GET",
        "/api/life/habits/history?habit=Morning%20Walk&from=2026-12-01&to=2026-12-02",
        Some(GROK_CLIENT),
        None,
    )
    .await;
    assert_eq!(span_status, StatusCode::OK);
    assert_eq!(span["completions"][0]["date"], "2026-12-01");
    assert_eq!(span["completions"][1]["date"], "2026-12-02");
    assert_eq!(span["completions"][1]["note"], "easy");

    let (order_status, _) = send_json(
        &app,
        "GET",
        "/api/life/habits/history?habit=Morning%20Walk&from=2026-12-02&to=2026-12-01",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(order_status, StatusCode::BAD_REQUEST);

    let (blank_status, _) =
        send_json(&app, "GET", "/api/life/habits/history", Some(HUMAN), None).await;
    assert_eq!(blank_status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn habit_recurrence_routes_replace_clear_and_reject_bad_rules() {
    let (_dir, app) = life_router().await;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "date": "2026-12-09" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(listed[0]["recurrence"].is_null());

    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["07:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, set) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({
            "habit": "sample",
            "recurrence": {
                "interval": 2,
                "unit": "week",
                "weekdays": ["friday", "Monday", "sunday"],
                "end": { "type": "never" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(set["habit"], "Sample");
    assert_eq!(set["recurrence"]["interval"], 2);
    assert_eq!(
        set["recurrence"]["weekdays"],
        json!(["sunday", "monday", "friday"])
    );

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed[0]["reminder_times"], json!(["07:00"]));
    assert_eq!(listed[0]["recurrence"]["unit"], "week");

    let (st, bad) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({
            "habit": "Sample",
            "recurrence": {
                "interval": 1,
                "unit": "day",
                "weekdays": ["monday"],
                "end": { "type": "never" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(bad["error"].as_str().unwrap().contains("only allowed"));

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed[0]["recurrence"]["unit"], "week");
    assert_eq!(listed[0]["reminder_times"], json!(["07:00"]));

    let (st, cleared) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "recurrence": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cleared["recurrence"].is_null());

    let (st, again) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({
            "habit": "Sample",
            "recurrence": {
                "interval": 1,
                "unit": "month",
                "end": { "type": "on", "date": "2026-12-31" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["recurrence"]["end"]["date"], "2026-12-31");

    let (st, deleted) = send_json(
        &app,
        "DELETE",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(deleted["recurrence"].is_null());

    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({
            "habit": "Sample",
            "recurrence": { "interval": 1, "unit": "year", "end": { "type": "after", "count": 3 } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, empty) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence?habit=Sample",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(empty["recurrence"].is_null());

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(listed[0]["recurrence"].is_null());
    assert_eq!(listed[0]["reminder_times"], json!(["07:00"]));

    let (st, missing) = send_json(
        &app,
        "DELETE",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({ "habit": "Missing" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], "habit not found");

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/archive",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, archived) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({
            "habit": "Sample",
            "recurrence": { "interval": 1, "unit": "day", "end": { "type": "never" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(archived["error"], "habit not found");
}

#[test]
fn recurrence_body_parser_rejects_incomplete_and_mismatched_names() {
    use crate::api::life::{parse_recurrence_delete, parse_recurrence_put};

    let cleared = parse_recurrence_put("", Some(" Sample ")).unwrap();
    assert_eq!(cleared.habit, "Sample");
    assert!(cleared.recurrence.is_none());
    assert!(parse_recurrence_put("", None).is_err());
    assert!(
        parse_recurrence_put("{}", None)
            .unwrap_err()
            .to_string()
            .contains("required")
    );
    assert!(
        parse_recurrence_put(r#"{"habit":"Sample"}"#, None)
            .unwrap_err()
            .to_string()
            .contains("recurrence is required")
    );
    assert!(parse_recurrence_put("null", None).is_err());
    assert!(parse_recurrence_put("not-json", Some("Sample")).is_err());
    assert!(parse_recurrence_put(r#"{"habit":1,"recurrence":null}"#, None).is_err());
    assert!(
        parse_recurrence_put(
            r#"{"habit":"Sample","recurrence":null,"times":["07:00"]}"#,
            None,
        )
        .unwrap_err()
        .to_string()
        .contains("unknown field 'times'")
    );
    assert!(
        parse_recurrence_put(r#"{"habit":"Other","recurrence":null}"#, Some("Sample"))
            .unwrap_err()
            .to_string()
            .contains("do not match")
    );
    let same =
        parse_recurrence_put(r#"{"habit":"Sample","recurrence":null}"#, Some("sample")).unwrap();
    assert_eq!(same.habit, "Sample");
    assert!(same.recurrence.is_none());

    assert_eq!(
        parse_recurrence_delete("", Some("Sample")).unwrap(),
        "Sample"
    );
    assert!(parse_recurrence_delete("", None).is_err());
    assert_eq!(
        parse_recurrence_delete(r#"{"habit":"Sample"}"#, None).unwrap(),
        "Sample"
    );
    assert!(parse_recurrence_delete(r#"{"habit":"Sample","recurrence":null}"#, None).is_err());
}

#[tokio::test]
async fn habit_due_route_expands_a_stored_rule() {
    let (_dir, app) = life_router().await;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "date": "2026-12-02" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/life/habits/reminders",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "times": ["07:00"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({
            "habit": "sample",
            "recurrence": {
                "interval": 2,
                "unit": "week",
                "weekdays": ["monday", "friday"],
                "end": { "type": "on", "date": "2026-12-18" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, due) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&from=2026-12-01&to=2026-12-20",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(due["habit"], "Sample");
    assert_eq!(due["from"], "2026-12-01");
    assert_eq!(due["to"], "2026-12-20");
    assert_eq!(
        due["due"],
        json!(["2026-12-04", "2026-12-14", "2026-12-18"])
    );
    assert!(due.get("reminder_times").is_none());

    let (st, listed) = send_json(
        &app,
        "GET",
        "/api/life/habits?date=2026-12-09",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(listed[0]["reminder_times"], json!(["07:00"]));

    let (st, cleared) = send_json(
        &app,
        "PUT",
        "/api/life/habits/recurrence",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "recurrence": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, empty) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&from=2026-12-01&to=2026-12-20",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cleared["recurrence"].is_null());
    assert!(empty["due"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn habit_due_route_rejects_bad_input_and_hides_archived_habits() {
    let (_dir, app) = life_router().await;
    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/checkin",
        Some(HUMAN),
        Some(json!({ "habit": "Sample", "date": "2026-12-01" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, missing_from) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&to=2026-12-20",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(missing_from["error"].as_str().unwrap().contains("from"));

    let (st, _) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&from=2026-12-20&to=2026-12-01",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, wide) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&from=2024-01-01&to=2025-01-01",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(wide["error"].as_str().unwrap().contains("366"));

    let (st, bad_date) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&from=2026-02-31&to=2026-03-01",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(bad_date["error"].as_str().unwrap().contains("YYYY-MM-DD"));

    let (st, unknown) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Missing&from=2026-12-01&to=2026-12-08",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(unknown["error"], "habit not found");

    let (st, _) = send_json(
        &app,
        "POST",
        "/api/life/habits/archive",
        Some(HUMAN),
        Some(json!({ "habit": "Sample" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, archived) = send_json(
        &app,
        "GET",
        "/api/life/habits/due?habit=Sample&from=2026-12-01&to=2026-12-08",
        Some(HUMAN),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(archived["error"], "habit not found");
}
