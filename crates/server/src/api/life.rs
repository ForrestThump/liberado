//! Typed HTTP API for the five Obsidian-backed life domains (`/api/life/*`).
//!
//! Mounted in the authenticated band so both human credentials and authorized external client
//! bearer tokens (`[[api.clients]]`) can read and mutate tasks, reminders, habits, events, and
//! daily notes through one single-writer daemon boundary (`LifeService`).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use liberado_common::WriteProvenance;
use liberado_life::{
    AppendDailyNoteRequest, ArchiveHabitRequest, ArchiveTaskRequest, CheckinHabitRequest,
    CompleteTaskRequest, CreateEventRequest, CreateReminderRequest, CreateTaskRequest,
    HabitHistoryQuery, LifeError, LifeService, ListEventsQuery, ListRemindersQuery, ListTasksQuery,
    ReopenTaskRequest, SetHabitRemindersRequest, SnoozeReminderRequest, SnoozeTaskRequest,
};
use serde::Deserialize;
use serde_json::json;

use crate::auth::tokens::Principal;
use crate::state::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct DateQuery {
    pub date: Option<String>,
}

pub(crate) fn require_life(state: &AppState) -> Result<&LifeService, LifeError> {
    state
        .life
        .as_deref()
        .ok_or_else(|| LifeError::Unavailable("life service is not available".into()))
}

pub(crate) fn provenance_for_principal(principal: Option<&Principal>) -> WriteProvenance {
    match principal {
        Some(Principal::Client { name }) => WriteProvenance::agent("life-api", name.clone()),
        Some(Principal::Human { .. }) | None => WriteProvenance::human(),
    }
}

pub(crate) fn life_err_response(err: LifeError) -> Response {
    let status = match &err {
        LifeError::BadRequest(_) => StatusCode::BAD_REQUEST,
        LifeError::NotFound(_) => StatusCode::NOT_FOUND,
        LifeError::Conflict(_) => StatusCode::CONFLICT,
        LifeError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        LifeError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(json!({ "error": err.to_string() }))).into_response()
}

fn principal_label(principal: Option<&Principal>) -> &str {
    principal.map_or("loopback", Principal::label)
}

pub async fn life_list_tasks(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListTasksQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    match life.list_tasks(&query).await {
        Ok(tasks) => (StatusCode::OK, Json(tasks)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_create_task(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<CreateTaskRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    tracing::info!(caller = principal_label(who), "life_create_task");
    match life.create_task(&req, &prov).await {
        Ok(res) => {
            let status = if res.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(res)).into_response()
        }
        Err(err) => life_err_response(err),
    }
}

pub async fn life_complete_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    principal: Option<Extension<Principal>>,
    req: Option<Json<CompleteTaskRequest>>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    let body = req.map(|Json(r)| r).unwrap_or_default();
    tracing::info!(caller = principal_label(who), task_id = %id, "life_complete_task");
    match life.complete_task(&id, &body, &prov).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_reopen_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    principal: Option<Extension<Principal>>,
    req: Option<Json<ReopenTaskRequest>>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    let body = req.map(|Json(r)| r).unwrap_or_default();
    tracing::info!(caller = principal_label(who), task_id = %id, "life_reopen_task");
    match life.reopen_task(&id, &body, &prov).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_archive_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    principal: Option<Extension<Principal>>,
    req: Option<Json<ArchiveTaskRequest>>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    let body = req.map(|Json(r)| r).unwrap_or_default();
    tracing::info!(caller = principal_label(who), task_id = %id, "life_archive_task");
    match life.archive_task(&id, &body, &prov).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_snooze_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<SnoozeTaskRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    tracing::info!(caller = principal_label(who), task_id = %id, "life_snooze_task");
    match life.snooze_task(&id, &req, &prov).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_list_reminders(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListRemindersQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    match life.list_reminders(&query) {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_create_reminder(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<CreateReminderRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    tracing::info!(caller = principal_label(who), "life_create_reminder");
    match life.create_reminder(&req) {
        Ok(res) => {
            let status = if res.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(res)).into_response()
        }
        Err(err) => life_err_response(err),
    }
}

pub async fn life_snooze_reminder(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<SnoozeReminderRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    tracing::info!(
        caller = principal_label(who),
        reminder_id = id,
        "life_snooze_reminder"
    );
    match life.snooze_reminder(id, &req) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_list_habits(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DateQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    match life.list_habits(query.date.as_deref()).await {
        Ok(habits) => (StatusCode::OK, Json(habits)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_habit_history(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HabitHistoryQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    match life.habit_history(&query).await {
        Ok(history) => (StatusCode::OK, Json(history)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_checkin_habit(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<CheckinHabitRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    tracing::info!(caller = principal_label(who), habit = %req.habit, "life_checkin_habit");
    match life.checkin_habit(&req, &prov).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_archive_habit(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<ArchiveHabitRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    tracing::info!(caller = principal_label(who), "life_archive_habit");
    match life.archive_habit(&req.habit).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_set_habit_reminders(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<SetHabitRemindersRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    tracing::info!(caller = principal_label(who), "life_set_habit_reminders");
    match life.set_habit_reminders(&req.habit, &req.times).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_list_events(
    State(state): State<Arc<AppState>>,
    Query(query): Query<ListEventsQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    match life.list_events(&query).await {
        Ok(events) => (StatusCode::OK, Json(events)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_create_event(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<CreateEventRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    tracing::info!(caller = principal_label(who), "life_create_event");
    match life.create_event(&req, &prov).await {
        Ok(res) => {
            let status = if res.created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(res)).into_response()
        }
        Err(err) => life_err_response(err),
    }
}

pub async fn life_read_daily_note(
    State(state): State<Arc<AppState>>,
    Query(query): Query<DateQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    match life.read_daily_note(query.date.as_deref()).await {
        Ok(note) => (StatusCode::OK, Json(note)).into_response(),
        Err(err) => life_err_response(err),
    }
}

pub async fn life_append_daily_note(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<AppendDailyNoteRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    tracing::info!(caller = principal_label(who), "life_append_daily_note");
    match life.append_daily_note(&req, &prov).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}
