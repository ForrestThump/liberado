//! Canonical MCP tool definitions and dispatch shared by the Streamable HTTP `/mcp/life`
//! endpoint and aligned 1:1 with the `liberado-life-mcp` stdio bridge.

use liberado_common::WriteProvenance;
use liberado_outbox::parse_habit_recurrence;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::daily::AppendDailyNoteRequest;
use crate::error::{LifeError, LifeResult};
use crate::events::{CreateEventRequest, ListEventsQuery};
use crate::habits::{
    ArchiveHabitRequest, CheckinHabitRequest, HabitDueQuery, HabitHistoryQuery,
    SetHabitRemindersRequest,
};
use crate::reminders::{CreateReminderRequest, ListRemindersQuery, SnoozeReminderRequest};
use crate::store::LifeService;
use crate::tasks::{
    ArchiveTaskRequest, CompleteTaskRequest, CreateTaskRequest, ListTasksQuery, ReopenTaskRequest,
    SnoozeTaskRequest, UpdateTaskRequest,
};

pub const LIFE_MCP_SERVER_NAME: &str = "liberado-life";
pub const LIFE_MCP_SERVER_VERSION: &str = "0.1.0";

/// JSON-RPC `tools/list` schema descriptors for the life tools.
pub fn tool_schemas() -> Vec<Value> {
    vec![
        tool_def(
            "life_list_tasks",
            "List tasks stored in Liberado. A stable id starts with lib-. Archived tasks are left out.",
            json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["open", "done", "all"] },
                    "note_path": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 500 },
                    "offset": { "type": "integer", "minimum": 0 }
                }
            }),
        ),
        tool_def(
            "life_create_task",
            "Create a task in Liberado. The same idempotency key and note path return the existing task. This does not edit the vault.",
            json!({
                "type": "object",
                "required": ["text"],
                "properties": {
                    "text": { "type": "string" },
                    "due_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "scheduled_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "priority": { "type": "string", "enum": ["highest", "high", "medium", "normal", "low", "lowest"] },
                    "note_path": { "type": "string" },
                    "idempotency_key": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_complete_task",
            "Mark a Liberado task done by id. A recurring task stays open and records the completion. An archived task is not found.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "note_path": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_reopen_task",
            "Reopen a done Liberado task by id. An open task is unchanged. An archived task is not found. This does not edit the vault.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "note_path": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_archive_task",
            "Archive a Liberado task by id. A second archive changes nothing. This does not edit the vault.",
            json!({
                "type": "object",
                "required": ["id"],
                "properties": {
                    "id": { "type": "string" },
                    "note_path": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_snooze_task",
            "Change a Liberado task's due date by id. An archived task is not found. This does not edit the vault.",
            json!({
                "type": "object",
                "required": ["id", "due_date"],
                "properties": {
                    "id": { "type": "string" },
                    "due_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "note_path": { "type": "string" }
                }
            }),
        ),
        // Mirrors the schema turbomcp builds for the stdio bridge so both transports
        // advertise the same declaration. A test in liberado-life-mcp asserts equality.
        tool_def(
            "life_update_task",
            "Edit a Liberado task by id: text, due date, scheduled date, or priority. Omitted fields stay as they are. An empty string clears a date or priority. An archived task is not found. This does not edit the vault.",
            json!({
                "type": "object",
                "properties": {
                    "id": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "title": "string",
                        "type": "string"
                    },
                    "text": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "title": "Nullable_string",
                        "type": ["string", "null"]
                    },
                    "due_date": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "title": "Nullable_string",
                        "type": ["string", "null"],
                        "description": "YYYY-MM-DD, or an empty string to clear"
                    },
                    "scheduled_date": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "title": "Nullable_string",
                        "type": ["string", "null"],
                        "description": "YYYY-MM-DD, or an empty string to clear"
                    },
                    "priority": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "title": "Nullable_string",
                        "type": ["string", "null"],
                        "description": "highest, high, medium, normal, low, or lowest; an empty string or normal clears"
                    },
                    "note_path": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "title": "Nullable_string",
                        "type": ["string", "null"]
                    }
                },
                "required": ["id"],
                "additionalProperties": false,
                "$schema": "https://json-schema.org/draft/2020-12/schema"
            }),
        ),
        tool_def(
            "life_list_reminders",
            "List durable reminders and delivery counts from the Liberado outbox.",
            json!({
                "type": "object",
                "properties": {
                    "status": { "type": "string", "enum": ["pending", "all"] },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                }
            }),
        ),
        tool_def(
            "life_create_reminder",
            "Queue a durable reminder in the Liberado outbox (survives daemon restart).",
            json!({
                "type": "object",
                "required": ["title", "due_at"],
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string" },
                    "due_at": { "type": "string", "description": "RFC 3339 UTC timestamp" },
                    "channel": { "type": "string", "enum": ["webpush", "telegram", "matrix"] },
                    "target": { "type": "string" },
                    "idempotency_key": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_snooze_reminder",
            "Snooze an existing outbox reminder by a number of minutes (1..10080).",
            json!({
                "type": "object",
                "required": ["id", "minutes"],
                "properties": {
                    "id": { "type": "integer" },
                    "minutes": { "type": "integer", "minimum": 1, "maximum": 10080 }
                }
            }),
        ),
        tool_def(
            "life_list_habits",
            "List tracked habits and their current and longest streaks from liberado.db.",
            json!({
                "type": "object",
                "properties": {
                    "date": { "type": "string", "description": "Optional YYYY-MM-DD reference date" }
                }
            }),
        ),
        tool_def(
            "life_checkin_habit",
            "Record a daily habit check-in in liberado.db. The same habit and date is idempotent. The habits note is left unchanged.",
            json!({
                "type": "object",
                "required": ["habit"],
                "properties": {
                    "habit": { "type": "string" },
                    "date": { "type": "string", "description": "Optional YYYY-MM-DD" },
                    "note": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_habit_history",
            "List completion dates for one habit from liberado.db. The date window is inclusive. An unknown or archived habit is not found.",
            json!({
                "type": "object",
                "required": ["habit"],
                "properties": {
                    "habit": { "type": "string" },
                    "from": { "type": "string", "description": "Optional inclusive YYYY-MM-DD" },
                    "to": { "type": "string", "description": "Optional inclusive YYYY-MM-DD" }
                }
            }),
        ),
        tool_def(
            "life_habit_due_days",
            "List due days for one habit from its stored recurrence rule. from and to are inclusive YYYY-MM-DD dates, at most 366 days. A habit with no rule has an empty list. Clock times stay on life_set_habit_reminders.",
            json!({
                "type": "object",
                "required": ["habit", "from", "to"],
                "properties": {
                    "habit": { "type": "string" },
                    "from": { "type": "string", "description": "Inclusive YYYY-MM-DD" },
                    "to": { "type": "string", "description": "Inclusive YYYY-MM-DD" }
                }
            }),
        ),
        tool_def(
            "life_archive_habit",
            "Archive a habit. The row stays in liberado.db and drops out of the list. Archiving it again changes nothing.",
            json!({
                "type": "object",
                "required": ["habit"],
                "properties": {
                    "habit": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_set_habit_reminders",
            "Replace a habit's local reminder times. Each time is HH:MM. An empty list clears reminders.",
            json!({
                "type": "object",
                "required": ["habit", "times"],
                "properties": {
                    "habit": { "type": "string" },
                    "times": {
                        "type": "array",
                        "items": { "type": "string", "description": "HH:MM, 24-hour" }
                    }
                }
            }),
        ),
        tool_def(
            "life_set_habit_recurrence",
            "Replace a habit's recurrence rule. interval is an integer >= 1. unit is day, week, month, or year. weekdays is required for week and forbidden otherwise. end is never, on a local date, or after a count. Clock times stay on life_set_habit_reminders.",
            json!({
                "type": "object",
                "required": ["habit", "recurrence"],
                "properties": {
                    "habit": { "type": "string" },
                    "recurrence": {
                        "type": "object",
                        "required": ["interval", "unit", "end"],
                        "properties": {
                            "interval": { "type": "integer", "minimum": 1 },
                            "unit": { "type": "string", "enum": ["day", "week", "month", "year"] },
                            "weekdays": {
                                "type": "array",
                                "items": {
                                    "type": "string",
                                    "enum": ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"]
                                }
                            },
                            "end": { "type": "object" }
                        }
                    }
                }
            }),
        ),
        tool_def(
            "life_clear_habit_recurrence",
            "Clear a habit's recurrence rule. Reminder times stay as they are.",
            json!({
                "type": "object",
                "required": ["habit"],
                "properties": {
                    "habit": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_list_events",
            "List upcoming Full Calendar events from the Obsidian vault.",
            json!({
                "type": "object",
                "properties": {
                    "from_date": { "type": "string", "description": "Optional YYYY-MM-DD" },
                    "days": { "type": "integer", "minimum": 0, "maximum": 90 }
                }
            }),
        ),
        tool_def(
            "life_create_event",
            "Create a Full Calendar event note in the Obsidian vault.",
            json!({
                "type": "object",
                "required": ["title", "date"],
                "properties": {
                    "title": { "type": "string" },
                    "date": { "type": "string", "description": "YYYY-MM-DD" },
                    "end_date": { "type": "string", "description": "YYYY-MM-DD" },
                    "start_time": { "type": "string", "description": "HH:MM" },
                    "end_time": { "type": "string", "description": "HH:MM" },
                    "all_day": { "type": "boolean" },
                    "notes": { "type": "string" },
                    "idempotency_key": { "type": "string" }
                }
            }),
        ),
        tool_def(
            "life_read_daily_note",
            "Read the Obsidian daily note for today or a specified YYYY-MM-DD date.",
            json!({
                "type": "object",
                "properties": {
                    "date": { "type": "string", "description": "Optional YYYY-MM-DD" }
                }
            }),
        ),
        tool_def(
            "life_append_daily_note",
            "Append text to the Obsidian daily note (optionally under a ## heading and idempotent via idempotency_key).",
            json!({
                "type": "object",
                "required": ["text"],
                "properties": {
                    "text": { "type": "string" },
                    "date": { "type": "string", "description": "Optional YYYY-MM-DD" },
                    "heading": { "type": "string" },
                    "idempotency_key": { "type": "string" }
                }
            }),
        ),
    ]
}

/// Dispatch one MCP tool invocation against [`LifeService`].
pub async fn dispatch_tool(
    service: &LifeService,
    name: &str,
    args: Value,
    provenance: &WriteProvenance,
) -> LifeResult<Value> {
    let args = if args.is_null() { json!({}) } else { args };
    if let Some(res) = dispatch_task_tool(service, name, &args, provenance).await {
        return res;
    }
    if let Some(res) = dispatch_reminder_tool(service, name, &args) {
        return res;
    }
    if let Some(res) = dispatch_habit_tool(service, name, &args, provenance).await {
        return res;
    }
    if let Some(res) = dispatch_event_tool(service, name, &args, provenance).await {
        return res;
    }
    if let Some(res) = dispatch_daily_tool(service, name, &args, provenance).await {
        return res;
    }
    Err(LifeError::NotFound(format!("unknown life tool '{name}'")))
}

async fn dispatch_task_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
    provenance: &WriteProvenance,
) -> Option<LifeResult<Value>> {
    if let Some(result) = dispatch_task_query(service, name, args, provenance).await {
        return Some(result);
    }
    dispatch_task_change(service, name, args, provenance).await
}

async fn dispatch_task_query(
    service: &LifeService,
    name: &str,
    args: &Value,
    provenance: &WriteProvenance,
) -> Option<LifeResult<Value>> {
    Some(match name {
        "life_list_tasks" => {
            let query: ListTasksQuery = match parse_args(args) {
                Ok(q) => q,
                Err(err) => return Some(Err(err)),
            };
            service.list_tasks(&query).await.and_then(to_value)
        }
        "life_create_task" => {
            let req: CreateTaskRequest = match parse_args(args) {
                Ok(r) => r,
                Err(err) => return Some(Err(err)),
            };
            service
                .create_task(&req, provenance)
                .await
                .and_then(to_value)
        }
        _ => return None,
    })
}

async fn dispatch_task_change(
    service: &LifeService,
    name: &str,
    args: &Value,
    provenance: &WriteProvenance,
) -> Option<LifeResult<Value>> {
    let value = match name {
        "life_complete_task" => complete_from_args(service, args, provenance).await,
        "life_reopen_task" => reopen_from_args(service, args, provenance).await,
        "life_archive_task" => archive_from_args(service, args, provenance).await,
        "life_snooze_task" => snooze_from_args(service, args, provenance).await,
        "life_update_task" => update_from_args(service, args, provenance).await,
        _ => return None,
    };
    Some(value)
}

async fn complete_from_args(
    service: &LifeService,
    args: &Value,
    provenance: &WriteProvenance,
) -> LifeResult<Value> {
    let (id, req) = id_and_request::<CompleteTaskRequest>(args)?;
    service
        .complete_task(&id, &req, provenance)
        .await
        .and_then(to_value)
}

async fn reopen_from_args(
    service: &LifeService,
    args: &Value,
    provenance: &WriteProvenance,
) -> LifeResult<Value> {
    let (id, req) = id_and_request::<ReopenTaskRequest>(args)?;
    service
        .reopen_task(&id, &req, provenance)
        .await
        .and_then(to_value)
}

async fn archive_from_args(
    service: &LifeService,
    args: &Value,
    provenance: &WriteProvenance,
) -> LifeResult<Value> {
    let (id, req) = id_and_request::<ArchiveTaskRequest>(args)?;
    service
        .archive_task(&id, &req, provenance)
        .await
        .and_then(to_value)
}

async fn snooze_from_args(
    service: &LifeService,
    args: &Value,
    provenance: &WriteProvenance,
) -> LifeResult<Value> {
    let (id, req) = id_and_request::<SnoozeTaskRequest>(args)?;
    service
        .snooze_task(&id, &req, provenance)
        .await
        .and_then(to_value)
}

async fn update_from_args(
    service: &LifeService,
    args: &Value,
    provenance: &WriteProvenance,
) -> LifeResult<Value> {
    let (id, req) = id_and_request::<UpdateTaskRequest>(args)?;
    service
        .update_task(&id, &req, provenance)
        .await
        .and_then(to_value)
}

fn id_and_request<T: DeserializeOwned>(args: &Value) -> LifeResult<(String, T)> {
    Ok((required_string(args, "id")?, parse_args(args)?))
}

fn dispatch_reminder_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
) -> Option<LifeResult<Value>> {
    Some(match name {
        "life_list_reminders" => parse_args::<ListRemindersQuery>(args)
            .and_then(|q| service.list_reminders(&q))
            .and_then(to_value),
        "life_create_reminder" => parse_args::<CreateReminderRequest>(args)
            .and_then(|r| service.create_reminder(&r))
            .and_then(to_value),
        "life_snooze_reminder" => required_i64(args, "id")
            .and_then(|id| {
                let req: SnoozeReminderRequest = parse_args(args)?;
                service.snooze_reminder(id, &req)
            })
            .and_then(to_value),
        _ => return None,
    })
}

async fn dispatch_habit_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
    provenance: &WriteProvenance,
) -> Option<LifeResult<Value>> {
    if let Some(result) = dispatch_due_tool(service, name, args).await {
        return Some(result);
    }
    if let Some(result) = dispatch_recurrence_tool(service, name, args).await {
        return Some(result);
    }
    Some(match name {
        "life_list_habits" => {
            let date = args.get("date").and_then(Value::as_str);
            service.list_habits(date).await.and_then(to_value)
        }
        "life_checkin_habit" => match parse_args::<CheckinHabitRequest>(args) {
            Ok(req) => service
                .checkin_habit(&req, provenance)
                .await
                .and_then(to_value),
            Err(err) => Err(err),
        },
        "life_habit_history" => match parse_args::<HabitHistoryQuery>(args) {
            Ok(query) => service.habit_history(&query).await.and_then(to_value),
            Err(err) => Err(err),
        },
        "life_archive_habit" => match parse_args::<ArchiveHabitRequest>(args) {
            Ok(req) => service.archive_habit(&req.habit).await.and_then(to_value),
            Err(err) => Err(err),
        },
        "life_set_habit_reminders" => match parse_args::<SetHabitRemindersRequest>(args) {
            Ok(req) => service
                .set_habit_reminders(&req.habit, &req.times)
                .await
                .and_then(to_value),
            Err(err) => Err(err),
        },
        _ => return None,
    })
}

async fn dispatch_due_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
) -> Option<LifeResult<Value>> {
    if name != "life_habit_due_days" {
        return None;
    }
    Some(match parse_args::<HabitDueQuery>(args) {
        Ok(query) => service.habit_due_days(&query).await.and_then(to_value),
        Err(err) => Err(err),
    })
}

async fn dispatch_recurrence_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
) -> Option<LifeResult<Value>> {
    match name {
        "life_set_habit_recurrence" => Some(set_recurrence_tool(service, args).await),
        "life_clear_habit_recurrence" => Some(clear_recurrence_tool(service, args).await),
        _ => None,
    }
}

async fn set_recurrence_tool(service: &LifeService, args: &Value) -> LifeResult<Value> {
    let habit = required_string(args, "habit")?;
    let rule = args
        .get("recurrence")
        .ok_or_else(|| LifeError::BadRequest("missing required field 'recurrence'".into()))?;
    let parsed = parse_habit_recurrence(rule)?;
    service
        .set_habit_recurrence(&habit, Some(parsed))
        .await
        .and_then(to_value)
}

async fn clear_recurrence_tool(service: &LifeService, args: &Value) -> LifeResult<Value> {
    let habit = required_string(args, "habit")?;
    service
        .set_habit_recurrence(&habit, None)
        .await
        .and_then(to_value)
}

async fn dispatch_event_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
    provenance: &WriteProvenance,
) -> Option<LifeResult<Value>> {
    Some(match name {
        "life_list_events" => match parse_args::<ListEventsQuery>(args) {
            Ok(query) => service.list_events(&query).await.and_then(to_value),
            Err(err) => Err(err),
        },
        "life_create_event" => match parse_args::<CreateEventRequest>(args) {
            Ok(req) => service
                .create_event(&req, provenance)
                .await
                .and_then(to_value),
            Err(err) => Err(err),
        },
        _ => return None,
    })
}

async fn dispatch_daily_tool(
    service: &LifeService,
    name: &str,
    args: &Value,
    provenance: &WriteProvenance,
) -> Option<LifeResult<Value>> {
    Some(match name {
        "life_read_daily_note" => {
            let date = args.get("date").and_then(Value::as_str);
            service.read_daily_note(date).await.and_then(to_value)
        }
        "life_append_daily_note" => match parse_args::<AppendDailyNoteRequest>(args) {
            Ok(req) => service
                .append_daily_note(&req, provenance)
                .await
                .and_then(to_value),
            Err(err) => Err(err),
        },
        _ => return None,
    })
}

fn tool_def(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema,
    })
}

fn parse_args<T: DeserializeOwned>(args: &Value) -> LifeResult<T> {
    serde_json::from_value(args.clone())
        .map_err(|err| LifeError::BadRequest(format!("invalid tool arguments: {err}")))
}

fn required_string(args: &Value, field: &str) -> LifeResult<String> {
    args.get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| LifeError::BadRequest(format!("missing required string field '{field}'")))
}

fn required_i64(args: &Value, field: &str) -> LifeResult<i64> {
    args.get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| LifeError::BadRequest(format!("missing required integer field '{field}'")))
}

fn to_value<T: serde::Serialize>(val: T) -> LifeResult<Value> {
    serde_json::to_value(val).map_err(|err| LifeError::Internal(err.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberado_config_loader::LifeConfig;
    use liberado_outbox::Outbox;
    use liberado_vault::Vault;

    use super::*;

    async fn test_service() -> (tempfile::TempDir, LifeService) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open("mcp-dispatch-test", dir.path().join("vault"))
            .await
            .unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
        let service = LifeService::new(
            vault,
            Some(outbox),
            LifeConfig::default(),
            "America/Chicago",
        );
        (dir, service)
    }

    #[tokio::test]
    async fn dispatch_tool_covers_all_twenty_tools_and_error_paths() {
        let (_dir, service) = test_service().await;
        let prov = WriteProvenance::human();

        assert_eq!(tool_schemas().len(), 22);

        // Tasks: create, list, snooze, complete + invalid args
        let created = dispatch_tool(
            &service,
            "life_create_task",
            json!({ "text": "Pay rent", "due_date": "2026-12-05", "idempotency_key": "rent-1" }),
            &prov,
        )
        .await
        .unwrap();
        let task_id = created["task"]["id"].as_str().unwrap().to_string();

        let listed = dispatch_tool(
            &service,
            "life_list_tasks",
            json!({ "status": "open" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);

        let snoozed = dispatch_tool(
            &service,
            "life_snooze_task",
            json!({ "id": task_id, "due_date": "2026-12-06" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(snoozed["due_date"], "2026-12-06");

        let updated = dispatch_tool(
            &service,
            "life_update_task",
            json!({
                "id": task_id,
                "text": "Pay rent early",
                "due_date": "2026-12-07",
                "scheduled_date": "2026-12-04",
                "priority": "high"
            }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(updated["task"]["text"], "Pay rent early");
        assert_eq!(updated["task"]["due_date"], "2026-12-07");
        assert_eq!(updated["task"]["scheduled_date"], "2026-12-04");
        assert_eq!(updated["task"]["priority"], "high");

        let cleared = dispatch_tool(
            &service,
            "life_update_task",
            json!({ "id": task_id, "due_date": null, "priority": "normal" }),
            &prov,
        )
        .await
        .unwrap();
        assert!(cleared["task"].get("due_date").is_none());
        assert!(cleared["task"].get("priority").is_none());
        assert!(
            dispatch_tool(
                &service,
                "life_update_task",
                json!({ "id": task_id }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_update_task",
                json!({ "id": task_id, "due_date": "not-a-date" }),
                &prov
            )
            .await
            .is_err()
        );

        let done = dispatch_tool(
            &service,
            "life_complete_task",
            json!({ "id": task_id }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(done["already_completed"], false);

        let reopened = dispatch_tool(
            &service,
            "life_reopen_task",
            json!({ "id": task_id }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(reopened["already_open"], false);
        let reopened_again = dispatch_tool(
            &service,
            "life_reopen_task",
            json!({ "id": task_id }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(reopened_again["already_open"], true);
        assert!(
            dispatch_tool(&service, "life_reopen_task", json!({}), &prov)
                .await
                .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_reopen_task",
                json!({ "id": task_id, "note_path": 123 }),
                &prov
            )
            .await
            .is_err()
        );

        assert!(
            dispatch_tool(
                &service,
                "life_list_tasks",
                json!({ "limit": "bad" }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(&service, "life_create_task", json!({}), &prov)
                .await
                .is_err()
        );
        assert!(
            dispatch_tool(&service, "life_complete_task", json!({}), &prov)
                .await
                .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_complete_task",
                json!({ "id": task_id, "note_path": 123 }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(&service, "life_snooze_task", json!({}), &prov)
                .await
                .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_snooze_task",
                json!({ "id": task_id }),
                &prov
            )
            .await
            .is_err()
        );

        // Reminders: create, list, snooze + invalid args
        let rem = dispatch_tool(
            &service,
            "life_create_reminder",
            json!({
                "title": "Standup",
                "due_at": "2026-12-05T15:00:00Z",
                "channel": "telegram",
                "target": "chat-1"
            }),
            &prov,
        )
        .await
        .unwrap();
        let rem_id = rem["id"].as_i64().unwrap();

        let rems = dispatch_tool(&service, "life_list_reminders", Value::Null, &prov)
            .await
            .unwrap();
        assert!(!rems["reminders"].as_array().unwrap().is_empty());

        let snoozed_rem = dispatch_tool(
            &service,
            "life_snooze_reminder",
            json!({ "id": rem_id, "minutes": 15 }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(snoozed_rem["id"], rem_id);
        assert!(
            dispatch_tool(&service, "life_snooze_reminder", json!({}), &prov)
                .await
                .is_err()
        );

        // Habits: checkin, list + invalid args
        let checkin = dispatch_tool(
            &service,
            "life_checkin_habit",
            json!({ "habit": "Walk", "date": "2026-12-05" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(checkin["already_checked_in"], false);

        let habits = dispatch_tool(
            &service,
            "life_list_habits",
            json!({ "date": "2026-12-05" }),
            &prov,
        )
        .await
        .unwrap();
        assert!(!habits.as_array().unwrap().is_empty());
        assert!(
            dispatch_tool(&service, "life_checkin_habit", json!({}), &prov)
                .await
                .is_err()
        );

        // Events: create, list + invalid args
        let ev = dispatch_tool(
            &service,
            "life_create_event",
            json!({ "title": "Dentist", "date": "2026-12-06", "all_day": true }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(ev["created"], true);

        let evs = dispatch_tool(
            &service,
            "life_list_events",
            json!({ "from_date": "2026-12-05", "days": 7 }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(evs.as_array().unwrap().len(), 1);
        assert!(
            dispatch_tool(
                &service,
                "life_list_events",
                json!({ "days": "bad" }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(&service, "life_create_event", json!({}), &prov)
                .await
                .is_err()
        );

        // Daily note: append, read + invalid args
        let appended = dispatch_tool(
            &service,
            "life_append_daily_note",
            json!({ "text": "Good morning", "date": "2026-12-05", "heading": "Log" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(appended["appended"], true);

        let daily = dispatch_tool(
            &service,
            "life_read_daily_note",
            json!({ "date": "2026-12-05" }),
            &prov,
        )
        .await
        .unwrap();
        assert!(daily["content"].as_str().unwrap().contains("Good morning"));
        assert!(
            dispatch_tool(&service, "life_append_daily_note", json!({}), &prov)
                .await
                .is_err()
        );

        // Unknown tool -> NotFound
        let err = dispatch_tool(&service, "life_nope", json!({}), &prov)
            .await
            .unwrap_err();
        assert!(matches!(err, LifeError::NotFound(_)));
    }

    #[tokio::test]
    async fn archive_tool_hides_the_task_from_list_complete_snooze_and_reopen() {
        let (_dir, service) = test_service().await;
        let prov = WriteProvenance::human();
        let created = dispatch_tool(
            &service,
            "life_create_task",
            json!({ "text": "File the receipt", "idempotency_key": "receipt-1" }),
            &prov,
        )
        .await
        .unwrap();
        let task_id = created["task"]["id"].as_str().unwrap();
        let kept = dispatch_tool(
            &service,
            "life_create_task",
            json!({ "text": "Keep this open", "idempotency_key": "keep-1" }),
            &prov,
        )
        .await
        .unwrap();
        let kept_id = kept["task"]["id"].as_str().unwrap();

        let archived = dispatch_tool(
            &service,
            "life_archive_task",
            json!({ "id": task_id }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(archived["already_archived"], false);
        assert_eq!(archived["id"], task_id);
        let again = dispatch_tool(
            &service,
            "life_archive_task",
            json!({ "id": task_id }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(again["already_archived"], true);

        let listed = dispatch_tool(
            &service,
            "life_list_tasks",
            json!({ "status": "all" }),
            &prov,
        )
        .await
        .unwrap();
        let ids: Vec<_> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|task| task["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec![kept_id]);
        assert!(
            dispatch_tool(
                &service,
                "life_complete_task",
                json!({ "id": task_id }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_snooze_task",
                json!({ "id": task_id, "due_date": "2026-12-20" }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_reopen_task",
                json!({ "id": task_id }),
                &prov
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(&service, "life_archive_task", json!({}), &prov)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn habit_archive_and_reminder_tools_follow_the_http_contract() {
        let (_dir, service) = test_service().await;
        let prov = WriteProvenance::human();
        dispatch_tool(
            &service,
            "life_checkin_habit",
            json!({ "habit": "Sample", "date": "2026-12-01" }),
            &prov,
        )
        .await
        .unwrap();
        let set = dispatch_tool(
            &service,
            "life_set_habit_reminders",
            json!({ "habit": "Sample", "times": ["07:00", "22:00"] }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(set["times"], json!(["07:00", "22:00"]));
        let replaced = dispatch_tool(
            &service,
            "life_set_habit_reminders",
            json!({ "habit": "Sample", "times": ["08:15"] }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(replaced["times"], json!(["08:15"]));
        assert!(
            dispatch_tool(
                &service,
                "life_set_habit_reminders",
                json!({ "habit": "Sample", "times": ["7:00"] }),
                &prov,
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(
                &service,
                "life_set_habit_reminders",
                json!({ "habit": "Missing", "times": ["07:00"] }),
                &prov,
            )
            .await
            .is_err()
        );
        let archived = dispatch_tool(
            &service,
            "life_archive_habit",
            json!({ "habit": "Sample" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(archived["status"], "archived");
        let again = dispatch_tool(
            &service,
            "life_archive_habit",
            json!({ "habit": "Sample" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(again["status"], "archived");
        let listed = dispatch_tool(&service, "life_list_habits", json!({}), &prov)
            .await
            .unwrap();
        assert!(listed.as_array().unwrap().is_empty());
        let hidden = dispatch_tool(
            &service,
            "life_habit_history",
            json!({ "habit": "Sample" }),
            &prov,
        )
        .await
        .unwrap_err();
        assert_eq!(hidden.to_string(), "habit not found");
        assert!(
            dispatch_tool(
                &service,
                "life_archive_habit",
                json!({ "habit": "Missing" }),
                &prov,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn habit_recurrence_tool_replaces_clears_and_rejects_bad_rules() {
        let (_dir, service) = test_service().await;
        let prov = WriteProvenance::human();
        dispatch_tool(
            &service,
            "life_checkin_habit",
            json!({ "habit": "Sample", "date": "2026-12-01" }),
            &prov,
        )
        .await
        .unwrap();
        dispatch_tool(
            &service,
            "life_set_habit_reminders",
            json!({ "habit": "Sample", "times": ["07:00"] }),
            &prov,
        )
        .await
        .unwrap();
        let set = dispatch_tool(
            &service,
            "life_set_habit_recurrence",
            json!({
                "habit": "sample",
                "recurrence": {
                    "interval": 1,
                    "unit": "week",
                    "weekdays": ["friday", "monday"],
                    "end": { "type": "never" }
                }
            }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(set["habit"], "Sample");
        assert_eq!(set["recurrence"]["unit"], "week");
        assert_eq!(set["recurrence"]["weekdays"], json!(["monday", "friday"]));

        let listed = dispatch_tool(
            &service,
            "life_list_habits",
            json!({ "date": "2026-12-01" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(listed[0]["reminder_times"], json!(["07:00"]));
        assert_eq!(listed[0]["recurrence"]["interval"], 1);

        let bad = dispatch_tool(
            &service,
            "life_set_habit_recurrence",
            json!({
                "habit": "Sample",
                "recurrence": {
                    "interval": 1,
                    "unit": "day",
                    "weekdays": ["monday"],
                    "end": { "type": "never" }
                }
            }),
            &prov,
        )
        .await
        .unwrap_err();
        assert!(bad.to_string().contains("only allowed"));
        assert_eq!(
            dispatch_tool(
                &service,
                "life_list_habits",
                json!({ "date": "2026-12-01" }),
                &prov,
            )
            .await
            .unwrap()[0]["recurrence"]["unit"],
            "week"
        );

        let cleared = dispatch_tool(
            &service,
            "life_clear_habit_recurrence",
            json!({ "habit": "Sample" }),
            &prov,
        )
        .await
        .unwrap();
        assert!(cleared["recurrence"].is_null());
        assert_eq!(
            dispatch_tool(
                &service,
                "life_list_habits",
                json!({ "date": "2026-12-01" }),
                &prov,
            )
            .await
            .unwrap()[0]["reminder_times"],
            json!(["07:00"])
        );

        let missing = dispatch_tool(
            &service,
            "life_clear_habit_recurrence",
            json!({ "habit": "Missing" }),
            &prov,
        )
        .await
        .unwrap_err();
        assert_eq!(missing.to_string(), "habit not found");
        let archived = dispatch_tool(
            &service,
            "life_archive_habit",
            json!({ "habit": "Sample" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(archived["status"], "archived");
        let hidden = dispatch_tool(
            &service,
            "life_set_habit_recurrence",
            json!({
                "habit": "Sample",
                "recurrence": { "interval": 1, "unit": "day", "end": { "type": "never" } }
            }),
            &prov,
        )
        .await
        .unwrap_err();
        assert_eq!(hidden.to_string(), "habit not found");
        assert!(
            dispatch_tool(
                &service,
                "life_set_habit_recurrence",
                json!({ "habit": "Sample" }),
                &prov,
            )
            .await
            .is_err()
        );
        assert!(
            dispatch_tool(&service, "life_set_habit_recurrence", json!({}), &prov)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn habit_history_tool_returns_dates_and_rejects_bad_arguments() {
        let (_dir, service) = test_service().await;
        let prov = WriteProvenance::human();
        dispatch_tool(
            &service,
            "life_checkin_habit",
            json!({ "habit": "Walk", "date": "2026-12-05", "note": "loop" }),
            &prov,
        )
        .await
        .unwrap();

        let history = dispatch_tool(
            &service,
            "life_habit_history",
            json!({ "habit": "walk", "from": "2026-12-05", "to": "2026-12-05" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(history["habit"], "Walk");
        assert_eq!(history["completions"][0]["date"], "2026-12-05");
        assert_eq!(history["completions"][0]["note"], "loop");
        assert!(
            history["completions"][0]["recorded_at"]
                .as_str()
                .unwrap()
                .contains('T')
        );

        let missing_name = dispatch_tool(&service, "life_habit_history", json!({}), &prov)
            .await
            .unwrap_err();
        assert!(missing_name.to_string().contains("habit name"));

        let bad_type = dispatch_tool(&service, "life_habit_history", json!({ "habit": 1 }), &prov)
            .await
            .unwrap_err();
        assert!(bad_type.to_string().contains("invalid tool arguments"));

        let unknown = dispatch_tool(
            &service,
            "life_habit_history",
            json!({ "habit": "Swim" }),
            &prov,
        )
        .await
        .unwrap_err();
        assert_eq!(unknown.to_string(), "habit not found");
    }

    #[tokio::test]
    async fn habit_due_tool_expands_a_stored_rule() {
        let (_dir, service) = test_service().await;
        let prov = WriteProvenance::human();
        dispatch_tool(
            &service,
            "life_checkin_habit",
            json!({ "habit": "Walk", "date": "2026-12-02" }),
            &prov,
        )
        .await
        .unwrap();
        dispatch_tool(
            &service,
            "life_set_habit_recurrence",
            json!({
                "habit": "Walk",
                "recurrence": {
                    "interval": 2,
                    "unit": "week",
                    "weekdays": ["monday", "friday"],
                    "end": { "type": "never" }
                }
            }),
            &prov,
        )
        .await
        .unwrap();
        let due = dispatch_tool(
            &service,
            "life_habit_due_days",
            json!({ "habit": "walk", "from": "2026-12-01", "to": "2026-12-20" }),
            &prov,
        )
        .await
        .unwrap();
        assert_eq!(due["habit"], "Walk");
        assert_eq!(
            due["due"],
            json!(["2026-12-04", "2026-12-14", "2026-12-18"])
        );

        dispatch_tool(
            &service,
            "life_clear_habit_recurrence",
            json!({ "habit": "Walk" }),
            &prov,
        )
        .await
        .unwrap();
        let cleared = dispatch_tool(
            &service,
            "life_habit_due_days",
            json!({ "habit": "Walk", "from": "2026-12-01", "to": "2026-12-20" }),
            &prov,
        )
        .await
        .unwrap();
        assert!(cleared["due"].as_array().unwrap().is_empty());

        let missing = dispatch_tool(
            &service,
            "life_habit_due_days",
            json!({ "habit": "Swim", "from": "2026-12-01", "to": "2026-12-20" }),
            &prov,
        )
        .await
        .unwrap_err();
        assert_eq!(missing.to_string(), "habit not found");
    }
}
