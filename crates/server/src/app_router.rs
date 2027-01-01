//! HTTP router bands: public sign-in, authenticated API, owner-only authority routes.

use std::sync::Arc;

use axum::Router;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tower_http::compression::CompressionLayer;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;

use crate::api;
use crate::auth;
use crate::dist_dir;
use crate::hooks;
use crate::shutdown;
use crate::state::AppState;

pub(crate) fn owner_only_routes(state: &Arc<AppState>) -> Router {
    Router::new()
        // Human-only. POST so a web-fetching MCP (GET only) cannot decide; owner-only so the
        // shell a coding run opens cannot decide either, which POST never stopped.
        .route(
            "/api/approvals/{id}/resolve",
            axum::routing::post(api::resolve_approval),
        )
        // Surface-only authority change. Deliberately POST, and deliberately absent from every
        // tool catalog — see the handler's docs for why both halves matter.
        .route(
            "/api/conversations/{id}/profile",
            axum::routing::post(api::set_conversation_profile),
        )
        .route(
            "/api/profiles/{name}",
            axum::routing::patch(api::rename_profile).delete(api::delete_profile),
        )
        .route(
            "/api/plugins/{id}",
            axum::routing::put(api::set_plugin_enabled),
        )
        .route("/api/models/select", axum::routing::post(api::select_model))
        .route(
            "/api/mcp/reload",
            axum::routing::post(api::reload_mcp_peers),
        )
        .route("/api/push/status", axum::routing::get(api::push_status))
        .route(
            "/api/push/vapid-public-key",
            axum::routing::get(api::vapid_public_key),
        )
        .route(
            "/api/push/subscriptions",
            axum::routing::get(api::list_subscriptions)
                .post(api::upsert_subscription)
                .delete(api::delete_subscription),
        )
        .route("/api/push/test", axum::routing::post(api::push_test))
        .route("/api/push/weekly", axum::routing::post(api::push_weekly))
        .route(
            "/api/client-errors",
            axum::routing::post(api::report_client_error),
        )
        .route("/api/outbox", axum::routing::get(api::list_outbox))
        .route(
            "/api/completions",
            axum::routing::get(api::list_completions),
        )
        .route(
            "/api/outbox/{id}/retry",
            axum::routing::post(api::retry_outbox),
        )
        .route(
            "/api/outbox/{id}",
            axum::routing::get(api::get_outbox_detail),
        )
        .route(
            "/api/outbox/{id}/complete",
            axum::routing::post(api::complete_outbox),
        )
        .route(
            "/api/outbox/{id}/snooze",
            axum::routing::post(api::snooze_outbox),
        )
        .route_layer(axum::middleware::from_fn(auth::require_owner))
        .with_state(state.clone())
}

/// Routes that need no credential, and why each one is safe without.
///
/// `GET /api/health` says only that the process is up. `GET /api/health/ready` reports
/// dependency health booleans and outbox counts (no secrets or vault contents) with HTTP 200/503
/// so Docker/systemd/homelab probes can check readiness without holding a human API token. The
/// three `auth` routes are how a credential is obtained in the first place. `POST /api/hooks/{name}` carries its own
/// per-hook shared secret (`X-Liberado-Hook-Secret`), which is the whole point of a webhook:
/// it is called by software that will never hold an API token.
///
/// `POST /api/outbox/ack` and `POST /api/outbox/action` are how the installed service
/// worker talks to the daemon. The worker has no owner cookie and no CSRF token, and
/// it must keep working after the owner signs out. Each call carries the per-row push
/// token from that notification. The token is compared in constant time to the row's
/// stored hash and authorizes only that row. Ack sets `acked_at`. Action runs the same
/// complete or snooze transition as the owner routes, and only for a completable vault
/// task (`task_due` with a vault-note source). A token does not open any other route.
/// Both posts use the process-wide JSON body limit. Ack has no rate limiter, and action
/// does not add one.
pub(crate) fn unauthenticated_routes(state: &Arc<AppState>, guard: &Arc<auth::ApiGuard>) -> Router {
    let hooks = Router::new()
        .route("/api/health/ready", axum::routing::get(api::health_ready))
        .route(
            "/api/hooks/{name}",
            axum::routing::post(hooks::trigger_hook),
        )
        .with_state(state.clone());
    let sign_in = Router::new()
        .route("/api/health", axum::routing::get(api::health))
        .route("/api/auth/login", axum::routing::post(api::auth_login))
        .route("/api/auth/logout", axum::routing::post(api::auth_logout))
        .route("/api/auth/session", axum::routing::get(api::auth_session))
        .route(
            "/api/auth/passkey/login/start",
            axum::routing::post(crate::auth::webauthn_handlers::passkey_login_start),
        )
        .route(
            "/api/auth/passkey/login/finish",
            axum::routing::post(crate::auth::webauthn_handlers::passkey_login_finish),
        )
        .with_state(guard.clone());
    let ack = Router::new()
        .route(
            "/api/outbox/ack",
            axum::routing::post(api::outbox_ack_with_state),
        )
        .route(
            "/api/outbox/action",
            axum::routing::post(api::outbox_action_with_state),
        )
        .with_state(state.clone());
    hooks.merge(sign_in).merge(ack)
}

/// The full HTTP/SSE API router plus the static frontend fallback. Work-starting routes are
/// grouped behind the drain middleware (it refuses with `shutting_down` once drain begins);
/// attach/cancel/park/list stay on the main router so clients can rejoin or stop work already in
/// flight. `POST /api/goals` is gated for the same reason as chat — the gate is the capability,
/// not the surface that happened to be wired first.
///
/// Three bands, outermost first: everything under `/api` except [`unauthenticated_routes`]
/// needs a credential; [`owner_only_routes`] additionally needs the owner's. The credential
/// layer is a `route_layer`, so it covers matched API routes and not the static fallback —
/// the sign-in page has to load before anyone can sign in.
pub(crate) fn build_app_router(state: &Arc<AppState>, guard: &Arc<auth::ApiGuard>) -> Router {
    let work_start_routes = Router::new()
        .route("/api/chat", axum::routing::post(api::chat))
        .route(
            "/api/chat/stream",
            axum::routing::get(api::chat_stream_get).post(api::chat_stream_post),
        )
        .route("/api/goals", axum::routing::post(api::goals_start))
        .route(
            "/api/voice/fast-turn",
            axum::routing::post(api::voice_fast_turn),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            shutdown::refuse_new_turns_if_draining,
        ))
        .with_state(state.clone());

    let authenticated = Router::new()
        .merge(work_start_routes)
        .route("/api/status", axum::routing::get(api::status))
        .route("/api/spend", axum::routing::get(api::spend_status))
        .route("/api/models", axum::routing::get(api::models))
        .route("/api/catalog", axum::routing::get(api::catalog))
        .route("/api/reactions", axum::routing::get(api::reactions))
        .route("/api/vault", axum::routing::get(api::vault))
        .route("/api/library", axum::routing::get(api::list_library))
        .route(
            "/api/conversations",
            axum::routing::get(api::list_conversations).post(api::create_conversation),
        )
        .route(
            "/api/conversations/search",
            axum::routing::get(api::search_conversations),
        )
        .route(
            "/api/conversations/{id}",
            axum::routing::get(api::get_conversation)
                .patch(api::patch_conversation_title)
                .delete(api::delete_conversation),
        )
        // Read-only. The operator dogfood MCP lists these rows. It does not decide them.
        .route(
            "/api/approvals/pending",
            axum::routing::get(api::list_pending_approvals),
        )
        .route(
            "/api/conversations/{id}/approvals",
            axum::routing::get(api::list_approvals),
        )
        // Read-only. The grant is the current session header, not a fresh policy resolve.
        .route(
            "/api/conversations/{id}/grant",
            axum::routing::get(api::get_header_grant),
        )
        // Read-only. The next turn's tool, MCP, and zone grants. No revoke on this route.
        .route(
            "/api/conversations/{id}/grants",
            axum::routing::get(api::conversation_grants),
        )
        // Rejoin a turn after a reload, and stop one on purpose. Both exist because a turn no
        // longer belongs to the connection that started it. Not gated by drain.
        .route(
            "/api/conversations/{id}/attach",
            axum::routing::get(api::attach_conversation),
        )
        .route(
            "/api/conversations/{id}/cancel",
            axum::routing::post(api::cancel_conversation_turn),
        )
        .route("/api/profiles", axum::routing::get(api::list_profiles))
        .route("/api/hooks", axum::routing::get(api::list_hooks))
        .route("/api/schedules", axum::routing::get(api::list_schedules))
        // The one unified list (S5′): chats and goal sessions, same rows.
        .route("/api/sessions", axum::routing::get(api::sessions_list))
        // Branch a conversation, keeping the original (copy semantics — a snapshot, not a pointer).
        .route(
            "/api/sessions/{id}/fork",
            axum::routing::post(api::session_fork),
        )
        .route("/api/goals/domains", axum::routing::get(api::goals_domains))
        // Coding project picker (S3/G4). Read-only; start still drain-gated.
        // Chat projects a person creates live on `/api/chat-projects` and have no root.
        .route("/api/projects", axum::routing::get(api::list_projects))
        .route(
            "/api/chat-projects",
            axum::routing::get(api::list_chat_projects).post(api::create_chat_project),
        )
        .route(
            "/api/chat-projects/{id}/chats",
            axum::routing::get(api::list_project_chats),
        )
        .route(
            "/api/chat-projects/{id}",
            axum::routing::patch(api::patch_chat_project).delete(api::delete_chat_project),
        )
        // List only — start is on `work_start_routes` (drain-gated).
        .route("/api/goals", axum::routing::get(api::goals_list))
        .route("/api/goals/{id}", axum::routing::get(api::goals_get))
        .route("/api/goals/{id}/diff", axum::routing::get(api::goals_diff))
        .route(
            "/api/goals/{id}/stream",
            axum::routing::get(api::goals_stream),
        )
        .route(
            "/api/goals/{id}/cancel",
            axum::routing::post(api::goals_cancel),
        )
        .route(
            "/api/goals/{id}/message",
            axum::routing::post(api::goals_message),
        )
        .route("/api/goals/{id}/park", axum::routing::post(api::goals_park))
        .route(
            "/api/goals/{id}/rewind",
            axum::routing::post(api::goals_rewind),
        )
        // Obsidian-backed life domain REST API + Streamable HTTP MCP endpoint.
        .route("/api/life/today", axum::routing::get(api::life_today))
        .route(
            "/api/life/tasks",
            axum::routing::get(api::life_list_tasks).post(api::life_create_task),
        )
        .route(
            "/api/life/tasks/{id}",
            axum::routing::patch(api::life_update_task),
        )
        .route(
            "/api/life/tasks/{id}/complete",
            axum::routing::post(api::life_complete_task),
        )
        .route(
            "/api/life/tasks/{id}/reopen",
            axum::routing::post(api::life_reopen_task),
        )
        .route(
            "/api/life/tasks/{id}/archive",
            axum::routing::post(api::life_archive_task),
        )
        .route(
            "/api/life/tasks/{id}/snooze",
            axum::routing::post(api::life_snooze_task),
        )
        .route(
            "/api/life/reminders",
            axum::routing::get(api::life_list_reminders).post(api::life_create_reminder),
        )
        .route(
            "/api/life/reminders/{id}/snooze",
            axum::routing::post(api::life_snooze_reminder),
        )
        .route(
            "/api/life/reminders/{id}/complete",
            axum::routing::post(api::life_complete_reminder),
        )
        .route(
            "/api/life/reminders/{id}/tomorrow",
            axum::routing::post(api::life_tomorrow_reminder),
        )
        .route(
            "/api/life/shrink",
            axum::routing::post(api::life_shrink_task),
        )
        .route(
            "/api/voice/transcribe",
            axum::routing::post(api::voice_transcribe)
                .layer(axum::extract::DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/api/voice/brain-dump",
            axum::routing::post(api::voice_brain_dump)
                .layer(axum::extract::DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route("/api/voice/speak", axum::routing::post(api::voice_speak))
        .route("/api/voice/status", axum::routing::get(api::voice_status))
        .route(
            "/api/life/habits",
            axum::routing::get(api::life_list_habits),
        )
        .route(
            "/api/life/habits/history",
            axum::routing::get(api::life_habit_history),
        )
        .route(
            "/api/life/habits/due",
            axum::routing::get(api::life_habit_due),
        )
        .route(
            "/api/life/habits/checkin",
            axum::routing::post(api::life_checkin_habit),
        )
        .route(
            "/api/life/habits/archive",
            axum::routing::post(api::life_archive_habit),
        )
        .route(
            "/api/life/habits/reminders",
            axum::routing::put(api::life_set_habit_reminders),
        )
        .route(
            "/api/life/habits/recurrence",
            axum::routing::put(api::life_put_habit_recurrence)
                .delete(api::life_delete_habit_recurrence),
        )
        .route(
            "/api/life/events",
            axum::routing::get(api::life_list_events).post(api::life_create_event),
        )
        .route(
            "/api/life/daily",
            axum::routing::get(api::life_read_daily_note),
        )
        .route(
            "/api/life/daily/append",
            axum::routing::post(api::life_append_daily_note),
        )
        .route(
            "/mcp/life",
            axum::routing::post(api::life_mcp_post)
                .get(api::life_mcp_get)
                .delete(api::life_mcp_delete),
        )
        .with_state(state.clone());

    let auth_guard_routes = Router::new()
        .route(
            "/api/auth/passkey/register/start",
            axum::routing::post(crate::auth::webauthn_handlers::passkey_register_start),
        )
        .route(
            "/api/auth/passkey/register/finish",
            axum::routing::post(crate::auth::webauthn_handlers::passkey_register_finish),
        )
        .route("/api/auth/passkeys", axum::routing::get(api::list_passkeys))
        .route(
            "/api/auth/passkeys/{id}",
            axum::routing::delete(api::delete_passkey).patch(api::patch_passkey),
        )
        .route(
            "/api/auth/sessions",
            axum::routing::get(api::list_auth_sessions),
        )
        .route(
            "/api/auth/sessions/{id}",
            axum::routing::delete(api::delete_auth_session),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            guard.clone(),
            auth::require_credential,
        ))
        .with_state(guard.clone());

    let api_surface = authenticated
        .merge(owner_only_routes(state))
        .route_layer(axum::middleware::from_fn_with_state(
            guard.clone(),
            auth::require_credential,
        ))
        .merge(unauthenticated_routes(state, guard))
        .merge(auth_guard_routes)
        .layer(axum::middleware::from_fn(
            crate::request_log::log_api_request,
        ));

    let app = match cors_layer(guard) {
        Some(cors) => api_surface.layer(cors),
        // No CORS response headers at all, which is what makes a cross-origin `fetch` fail.
        // `CorsLayer::permissive()` stood here and answered every origin with
        // `Access-Control-Allow-Origin: *`, so any page the browser loaded could read the
        // control plane.
        None => api_surface,
    };

    // Client routes. A refresh must receive the app shell. ServeDir only has
    // built files, so these paths are named here.
    app.route("/notifications", get(webui_shell))
        .route("/notifications/{id}", get(webui_shell))
        .route("/projects", get(webui_shell))
        .route("/projects/{id}", get(webui_shell))
        // Compression is scoped to the static fallback, deliberately not applied to the router as
        // a whole. The payload that needs it is the release .wasm (multi-MB, ~4x compressible, and
        // the whole page blocks on it over the tailnet); the payload that must never be buffered
        // is `/api/chat/stream`, where holding bytes back turns a live turn into a frozen UI.
        // Scoping it here makes that impossible by construction rather than by trusting a
        // predicate.
        .fallback_service(
            tower::ServiceBuilder::new()
                .layer(CompressionLayer::new())
                .service(ServeDir::new(dist_dir())),
        )
        .layer(axum::middleware::from_fn_with_state(
            guard.clone(),
            crate::browser_redirect::redirect_browser_origin,
        ))
}

async fn webui_shell() -> Response {
    let path = format!("{}/index.html", dist_dir());
    match tokio::fs::read(&path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], bytes).into_response(),
        Err(_) => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}

/// A CORS layer for the exact origins the operator listed, or `None` when the list is empty.
///
/// Empty is the default and the normal deployment: the WebUI is served by this same daemon on
/// this same origin, so it needs no CORS at all. The list exists for the `dx serve` dev loop,
/// where the UI is on `:8080` and the API on `:4201`. Every entry is matched exactly — there is
/// no wildcard, and `ApiConfig::problems` refuses `*` before the daemon starts.
pub(crate) fn cors_layer(guard: &Arc<auth::ApiGuard>) -> Option<CorsLayer> {
    let origins: Vec<axum::http::HeaderValue> = guard
        .allowed_origins
        .iter()
        .filter_map(|o| o.parse().ok())
        .collect();
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(origins)
            .allow_credentials(true)
            .allow_headers([
                axum::http::header::AUTHORIZATION,
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderName::from_static(auth::sessions::CSRF_HEADER),
            ])
            .allow_methods([
                axum::http::Method::GET,
                axum::http::Method::POST,
                axum::http::Method::PUT,
                axum::http::Method::PATCH,
                axum::http::Method::DELETE,
            ]),
    )
}
