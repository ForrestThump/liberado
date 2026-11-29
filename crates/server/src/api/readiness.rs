//! `GET /api/health/ready` — live dependency readiness probe.
//!
//! Unlike `GET /api/health` (liveness: "the process responds"), readiness verifies real runtime
//! dependencies: vault watcher active state, configured inference provider reachability, Telegram
//! `getMe` credential validity, MCP pool health, outbox backlog, and free disk space.
//!
//! Returns HTTP `200 OK` when every required dependency is healthy and `503 Service Unavailable`
//! when any required check fails. Never includes tokens, secrets, or vault file contents.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::{Json, extract::State, http::StatusCode, response::IntoResponse};
use liberado_common::UtcStamp;
use liberado_notify::TelegramNotifier;
use serde::{Deserialize, Serialize};

use crate::state::AppState;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MIN_FREE_DISK_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadinessCheck {
    pub name: String,
    pub ok: bool,
    pub required: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadinessOutbox {
    pub pending: u64,
    pub failed: u64,
    pub dead: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_pending_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReadinessReport {
    pub ready: bool,
    pub checks: Vec<ReadinessCheck>,
    pub outbox: ReadinessOutbox,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_disk_bytes: Option<u64>,
}

pub async fn health_ready(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let report = evaluate_readiness(&state).await;
    let code = if report.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(report))
}

pub async fn evaluate_readiness(state: &AppState) -> ReadinessReport {
    let watcher = check_vault_watcher(state);
    let provider = check_provider(state).await;
    let telegram = check_telegram_channels().await;
    let mcp_pool = check_mcp_pool(state);
    let (outbox_check, outbox) = check_outbox(state);
    let (disk_check, free_disk_bytes) = check_disk_space(&state.data_dir);

    let checks = vec![
        watcher,
        provider,
        telegram,
        mcp_pool,
        outbox_check,
        disk_check,
    ];
    let ready = checks.iter().all(|c| c.ok || !c.required);
    ReadinessReport {
        ready,
        checks,
        outbox,
        free_disk_bytes,
    }
}

fn check_vault_watcher(state: &AppState) -> ReadinessCheck {
    let active = state.watcher_active.load(Ordering::Relaxed);
    let dir_ok = Path::new(&state.vault_path).is_dir();
    if active && dir_ok {
        return ok_check("vault_watcher", true, "active", None);
    }
    let reason = if !dir_ok {
        "vault directory is not readable"
    } else {
        "vault watcher is stopped"
    };
    fail_check("vault_watcher", true, reason)
}

async fn check_provider(state: &AppState) -> ReadinessCheck {
    let Some(provider) = state.provider.as_ref() else {
        return skipped_check("provider", "no inference provider configured");
    };
    match tokio::time::timeout(PROBE_TIMEOUT, provider.list_models()).await {
        Ok(Ok(models)) => ok_check(
            "provider",
            true,
            "ok",
            Some(format!("{} models reachable", models.len())),
        ),
        Ok(Err(err)) => fail_check("provider", true, &format!("provider error: {err}")),
        Err(_) => fail_check("provider", true, "provider ping timed out"),
    }
}

/// Verify configured Telegram bot tokens via `getMe`. Shared by `/api/health/ready` and `doctor`.
pub async fn check_telegram_channels() -> ReadinessCheck {
    let bots = configured_telegram_bots();
    if bots.is_empty() {
        return skipped_check("telegram", "no Telegram bot token configured");
    }
    check_telegram_bot_list(&bots, PROBE_TIMEOUT).await
}

fn configured_telegram_bots() -> Vec<(&'static str, TelegramNotifier)> {
    let mut bots = Vec::new();
    if let Some(main) = TelegramNotifier::from_env() {
        bots.push(("main", main));
    }
    if let Some(reminder) = TelegramNotifier::from_reminder_env() {
        bots.push(("reminder", reminder));
    }
    bots
}

async fn check_telegram_bot_list(
    bots: &[(&str, TelegramNotifier)],
    timeout: Duration,
) -> ReadinessCheck {
    let mut ok_labels = Vec::new();
    let mut failures = Vec::new();
    for (label, notifier) in bots {
        match notifier.verify_credentials(timeout).await {
            Ok(username) => ok_labels.push(format!("{label}:@{username}")),
            Err(err) => failures.push(format!("{label}: {err}")),
        }
    }
    if failures.is_empty() {
        ok_check("telegram", true, "ok", Some(ok_labels.join(", ")))
    } else {
        fail_check("telegram", true, &failures.join("; "))
    }
}

fn check_mcp_pool(state: &AppState) -> ReadinessCheck {
    let peers = crate::api::mcp_status::from_state(state);
    if peers.is_empty() {
        return skipped_check("mcp_pool", "no MCP peers configured");
    }
    let degraded: Vec<String> = peers
        .iter()
        .filter(|p| p.state != "connected")
        .map(|p| p.name.clone())
        .collect();
    if degraded.is_empty() {
        ok_check(
            "mcp_pool",
            true,
            "ok",
            Some(format!("{} peers connected", peers.len())),
        )
    } else {
        fail_check(
            "mcp_pool",
            true,
            &format!("degraded peers: {}", degraded.join(", ")),
        )
    }
}

fn check_outbox(state: &AppState) -> (ReadinessCheck, ReadinessOutbox) {
    let Some(outbox) = state.outbox.as_ref() else {
        return (
            skipped_check("outbox", "outbox not attached"),
            ReadinessOutbox::default(),
        );
    };
    match outbox.counts(UtcStamp::now()) {
        Ok(counts) => {
            let summary = ReadinessOutbox {
                pending: counts.pending,
                failed: counts.failed,
                dead: counts.dead,
                oldest_pending_secs: counts.oldest_pending_secs,
            };
            if counts.dead > 0 {
                return (
                    fail_check(
                        "outbox",
                        true,
                        &format!("{} dead outbox items require attention", counts.dead),
                    ),
                    summary,
                );
            }
            (
                ok_check(
                    "outbox",
                    true,
                    "ok",
                    Some(format!(
                        "pending={} failed={} dead=0",
                        counts.pending, counts.failed
                    )),
                ),
                summary,
            )
        }
        Err(err) => (
            fail_check("outbox", true, &format!("outbox query failed: {err}")),
            ReadinessOutbox::default(),
        ),
    }
}

/// Check free disk space at `path` against `LIBERADO_MIN_FREE_DISK_BYTES` (default 512 MiB).
pub fn check_disk_space(path: &Path) -> (ReadinessCheck, Option<u64>) {
    let min_bytes = min_free_disk_bytes();
    let probe_path = existing_ancestor(path);
    match fs4::available_space(probe_path) {
        Ok(free) if free >= min_bytes => (
            ok_check(
                "disk",
                true,
                "ok",
                Some(format!("{} MiB free", free / (1024 * 1024))),
            ),
            Some(free),
        ),
        Ok(free) => (
            fail_check(
                "disk",
                true,
                &format!(
                    "low free disk space: {} MiB free (minimum {} MiB)",
                    free / (1024 * 1024),
                    min_bytes / (1024 * 1024)
                ),
            ),
            Some(free),
        ),
        Err(err) => (
            fail_check("disk", true, &format!("disk probe failed: {err}")),
            None,
        ),
    }
}

fn existing_ancestor(path: &Path) -> &Path {
    let mut cursor = path;
    while !cursor.exists() {
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => break,
        }
    }
    cursor
}

fn min_free_disk_bytes() -> u64 {
    std::env::var("LIBERADO_MIN_FREE_DISK_BYTES")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_MIN_FREE_DISK_BYTES)
}

fn ok_check(name: &str, required: bool, status: &str, detail: Option<String>) -> ReadinessCheck {
    ReadinessCheck {
        name: name.to_string(),
        ok: true,
        required,
        status: status.to_string(),
        detail,
    }
}

fn fail_check(name: &str, required: bool, detail: &str) -> ReadinessCheck {
    ReadinessCheck {
        name: name.to_string(),
        ok: false,
        required,
        status: "error".to_string(),
        detail: Some(detail.to_string()),
    }
}

fn skipped_check(name: &str, detail: &str) -> ReadinessCheck {
    ReadinessCheck {
        name: name.to_string(),
        ok: true,
        required: false,
        status: "skipped".to_string(),
        detail: Some(detail.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use liberado_session_store::SessionStore;
    use tower::ServiceExt;

    async fn mock_telegram_server(
        code: StatusCode,
        body: serde_json::Value,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/bot{token}/getMe",
            get(move || {
                let body = body.clone();
                async move { (code, Json(body)) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}/bot"), handle)
    }

    #[tokio::test]
    async fn health_ready_returns_200_when_watcher_and_disk_healthy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("vault")).unwrap();
        let sessions = Arc::new(SessionStore::open(dir.path()).await);
        let state = Arc::new(AppState::for_test(sessions, None, dir.path().to_path_buf()));
        state.watcher_active.store(true, Ordering::Relaxed);

        let guard = crate::auth::ApiGuard::with_auth(crate::auth::ApiAuth::from_values(None, &[]));
        let app = crate::build_app_router(&state, &guard);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/health/ready")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let report: ReadinessReport = serde_json::from_slice(&bytes).unwrap();
        assert!(report.ready);
        assert!(report.free_disk_bytes.is_some());
    }

    #[tokio::test]
    async fn health_ready_returns_503_when_watcher_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionStore::open(dir.path()).await);
        let state = Arc::new(AppState::for_test(sessions, None, dir.path().to_path_buf()));
        state.watcher_active.store(false, Ordering::Relaxed);

        let guard = crate::auth::ApiGuard::with_auth(crate::auth::ApiAuth::from_values(None, &[]));
        let app = crate::build_app_router(&state, &guard);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/health/ready")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let report: ReadinessReport = serde_json::from_slice(&bytes).unwrap();
        assert!(!report.ready);
        assert!(
            report
                .checks
                .iter()
                .any(|c| c.name == "vault_watcher" && !c.ok)
        );
    }

    #[tokio::test]
    async fn telegram_check_fails_when_token_is_revoked() {
        let (ok_base, ok_handle) = mock_telegram_server(
            StatusCode::OK,
            serde_json::json!({ "ok": true, "result": { "username": "healthy_bot" } }),
        )
        .await;
        let ok_bot = TelegramNotifier::new("good-tok", "42").with_api_base(ok_base);
        let ok_res = check_telegram_bot_list(&[("main", ok_bot)], Duration::from_secs(2)).await;
        assert!(ok_res.ok, "expected healthy telegram check: {ok_res:?}");
        ok_handle.abort();

        let (bad_base, bad_handle) = mock_telegram_server(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({ "ok": false, "error_code": 401, "description": "Unauthorized" }),
        )
        .await;
        let bad_bot = TelegramNotifier::new("revoked-secret-999", "42").with_api_base(bad_base);
        let bad_res = check_telegram_bot_list(&[("main", bad_bot)], Duration::from_secs(2)).await;
        assert!(!bad_res.ok);
        assert!(bad_res.required);
        let detail = bad_res.detail.as_deref().unwrap_or("");
        assert!(
            detail.contains("401"),
            "detail should mention 401: {detail}"
        );
        assert!(
            !detail.contains("revoked-secret-999"),
            "must never leak bot token"
        );
        bad_handle.abort();
    }
}
