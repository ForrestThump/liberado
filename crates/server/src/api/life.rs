//! Typed HTTP API for the five Obsidian-backed life domains (`/api/life/*`).
//!
//! Mounted in the authenticated band so both human credentials and authorized external client
//! bearer tokens (`[[api.clients]]`) can read and mutate tasks, reminders, habits, events, and
//! daily notes through one single-writer daemon boundary (`LifeService`).

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use liberado_common::WriteProvenance;
use liberado_life::{
    AppendDailyNoteRequest, ArchiveHabitRequest, ArchiveTaskRequest, CheckinHabitRequest,
    CompleteTaskRequest, CreateEventRequest, CreateReminderRequest, CreateTaskRequest,
    HabitDueQuery, HabitHistoryQuery, LifeError, LifeService, ListEventsQuery, ListRemindersQuery,
    ListTasksQuery, ReopenTaskRequest, SetHabitRemindersRequest, SnoozeReminderRequest,
    SnoozeTaskRequest, UpdateTaskRequest,
};
use liberado_outbox::{HabitRecurrence, parse_habit_recurrence};
use serde::Deserialize;
use serde_json::{Map, Value, json};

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

pub async fn life_update_task(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<UpdateTaskRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let who = principal.as_ref().map(|e| &e.0);
    let prov = provenance_for_principal(who);
    tracing::info!(caller = principal_label(who), task_id = %id, "life_update_task");
    match life.update_task(&id, &req, &prov).await {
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

pub async fn life_habit_due(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HabitDueQuery>,
) -> Response {
    let life = match require_life(&state) {
        Ok(life) => life,
        Err(err) => return life_err_response(err),
    };
    match life.habit_due_days(&query).await {
        Ok(due) => (StatusCode::OK, Json(due)).into_response(),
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

pub async fn life_put_habit_recurrence(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Query(query): Query<HabitNameQuery>,
    body: Bytes,
) -> Response {
    apply_recurrence(
        &state,
        principal.as_ref().map(|ext| &ext.0),
        true,
        &query,
        &body,
    )
    .await
}

pub async fn life_delete_habit_recurrence(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Query(query): Query<HabitNameQuery>,
    body: Bytes,
) -> Response {
    apply_recurrence(
        &state,
        principal.as_ref().map(|ext| &ext.0),
        false,
        &query,
        &body,
    )
    .await
}

async fn apply_recurrence(
    state: &AppState,
    who: Option<&Principal>,
    replace: bool,
    query: &HabitNameQuery,
    body: &Bytes,
) -> Response {
    let life = match require_life(state) {
        Ok(life) => life,
        Err(err) => return life_err_response(err),
    };
    let text = match std::str::from_utf8(body) {
        Ok(text) => text,
        Err(_) => {
            return life_err_response(LifeError::BadRequest(
                "recurrence body must be UTF-8 JSON".into(),
            ));
        }
    };
    let parsed = if replace {
        parse_recurrence_put(text, query.habit.as_deref()).map(|put| (put.habit, put.recurrence))
    } else {
        parse_recurrence_delete(text, query.habit.as_deref()).map(|habit| (habit, None))
    };
    let (habit, rule) = match parsed {
        Ok(parsed) => parsed,
        Err(err) => return life_err_response(err),
    };
    if replace {
        tracing::info!(caller = principal_label(who), "life_put_habit_recurrence");
    } else {
        tracing::info!(
            caller = principal_label(who),
            "life_delete_habit_recurrence"
        );
    }
    match life.set_habit_recurrence(&habit, rule).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => life_err_response(err),
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct HabitNameQuery {
    habit: Option<String>,
}

#[derive(Debug)]
pub(crate) struct RecurrencePut {
    pub habit: String,
    pub recurrence: Option<HabitRecurrence>,
}

pub(crate) fn parse_recurrence_put(
    body: &str,
    query_habit: Option<&str>,
) -> Result<RecurrencePut, LifeError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(RecurrencePut {
            habit: require_habit(None, query_habit)?,
            recurrence: None,
        });
    }
    let obj = json_object(trimmed)?;
    reject_body_fields(&obj, &["habit", "recurrence"])?;
    let habit = require_habit(habit_field(obj.get("habit"))?.as_deref(), query_habit)?;
    let recurrence = recurrence_field(obj.get("recurrence"))?;
    Ok(RecurrencePut { habit, recurrence })
}

pub(crate) fn parse_recurrence_delete(
    body: &str,
    query_habit: Option<&str>,
) -> Result<String, LifeError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return require_habit(None, query_habit);
    }
    let obj = json_object(trimmed)?;
    reject_body_fields(&obj, &["habit"])?;
    require_habit(habit_field(obj.get("habit"))?.as_deref(), query_habit)
}

fn json_object(body: &str) -> Result<Map<String, Value>, LifeError> {
    let value: Value = serde_json::from_str(body)
        .map_err(|_| LifeError::BadRequest("recurrence body must be JSON".into()))?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| LifeError::BadRequest("recurrence body must be a JSON object".into()))
}

fn reject_body_fields(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), LifeError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(LifeError::BadRequest(format!(
                "recurrence body has unknown field '{key}'"
            )));
        }
    }
    Ok(())
}

fn habit_field(value: Option<&Value>) -> Result<Option<String>, LifeError> {
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(LifeError::BadRequest("habit must be a string".into())),
    }
}

fn recurrence_field(value: Option<&Value>) -> Result<Option<HabitRecurrence>, LifeError> {
    match value {
        None => Err(LifeError::BadRequest(
            "recurrence is required; use null, DELETE, or an empty body to clear it".into(),
        )),
        Some(Value::Null) => Ok(None),
        Some(rule) => parse_habit_recurrence(rule)
            .map(Some)
            .map_err(LifeError::from),
    }
}

fn require_habit(body_habit: Option<&str>, query_habit: Option<&str>) -> Result<String, LifeError> {
    let body = nonempty(body_habit);
    let query = nonempty(query_habit);
    match (body, query) {
        (Some(left), Some(right)) if !left.eq_ignore_ascii_case(right) => Err(
            LifeError::BadRequest("habit in the body and the query do not match".into()),
        ),
        (Some(left), _) => Ok(left.to_string()),
        (None, Some(right)) => Ok(right.to_string()),
        (None, None) => Err(LifeError::BadRequest("habit name is required".into())),
    }
}

fn nonempty(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|text| !text.is_empty())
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
