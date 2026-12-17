//! Liberado life MCP stdio bridge.
//!
//! Thin `stdio` server that exposes the life domains by calling the running
//! `liberado` daemon's `/api/life/*` HTTP API. Tasks and habits are rows in Liberado.
//! Events and daily notes stay in the vault. The habits note is left in place.
//! Because all mutations pass through the daemon, local and remote clients share per-note locks,
//! optimistic CAS retries, SQLite WAL durability, and provenance attribution.

mod client;

use client::{ClientError, LifeClient};
use serde_json::{Map, Value, json};
use turbomcp::prelude::*;

#[derive(Clone)]
struct LifeMcpServer {
    client: LifeClient,
}

impl LifeMcpServer {
    fn from_client(client: LifeClient) -> Self {
        Self { client }
    }
}

fn map_err(err: ClientError) -> McpError {
    match err {
        ClientError::Invalid(msg) => McpError::invalid_params(msg),
        ClientError::Http(400 | 422, msg) => McpError::invalid_params(msg),
        other => McpError::internal(other.to_string()),
    }
}

fn to_pretty_json(value: &Value) -> McpResult<String> {
    serde_json::to_string_pretty(value).map_err(|err| McpError::internal(err.to_string()))
}

/// An empty edit field on this transport clears the stored value.
fn nullable_text(raw: String) -> Value {
    if raw.trim().is_empty() {
        Value::Null
    } else {
        Value::String(raw)
    }
}

fn encode_segment(raw: &str) -> Result<String, McpError> {
    let trimmed = raw.trim();
    let valid = !trimmed.is_empty()
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'^'));
    if !valid {
        return Err(McpError::invalid_params(format!(
            "invalid path identifier '{raw}'"
        )));
    }
    Ok(trimmed.to_string())
}

#[turbomcp::server(
    name = "liberado-life",
    version = "0.1.0",
    description = "Life tools via the Liberado daemon HTTP API. Tasks and habits are stored in Liberado. Events and daily notes stay in the vault."
)]
impl LifeMcpServer {
    #[tool(
        description = "List tasks stored in Liberado. A stable id starts with lib-. Archived tasks are left out."
    )]
    async fn life_list_tasks(
        &self,
        status: Option<String>,
        note_path: Option<String>,
        limit: Option<usize>,
    ) -> McpResult<String> {
        let mut query = Vec::new();
        if let Some(s) = status {
            query.push(("status", s));
        }
        if let Some(p) = note_path {
            query.push(("note_path", p));
        }
        if let Some(l) = limit {
            query.push(("limit", l.to_string()));
        }
        let val = self
            .client
            .get_json("/api/life/tasks", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Create a task in Liberado. The same idempotency key and note path return the existing task. This does not edit the vault."
    )]
    async fn life_create_task(
        &self,
        text: String,
        due_date: Option<String>,
        scheduled_date: Option<String>,
        priority: Option<String>,
        note_path: Option<String>,
        idempotency_key: Option<String>,
    ) -> McpResult<String> {
        let val = self
            .client
            .post_json(
                "/api/life/tasks",
                &json!({
                    "text": text,
                    "due_date": due_date,
                    "scheduled_date": scheduled_date,
                    "priority": priority,
                    "note_path": note_path,
                    "idempotency_key": idempotency_key,
                }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Mark a Liberado task done by id. A recurring task stays open and records the completion. An archived task is not found."
    )]
    async fn life_complete_task(&self, id: String, note_path: Option<String>) -> McpResult<String> {
        let seg = encode_segment(&id)?;
        let val = self
            .client
            .post_json(
                &format!("/api/life/tasks/{seg}/complete"),
                &json!({ "note_path": note_path }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Reopen a done Liberado task by id. An open task is unchanged. An archived task is not found. This does not edit the vault."
    )]
    async fn life_reopen_task(&self, id: String, note_path: Option<String>) -> McpResult<String> {
        let seg = encode_segment(&id)?;
        let val = self
            .client
            .post_json(
                &format!("/api/life/tasks/{seg}/reopen"),
                &json!({ "note_path": note_path }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Archive a Liberado task by id. A second archive changes nothing. This does not edit the vault."
    )]
    async fn life_archive_task(&self, id: String, note_path: Option<String>) -> McpResult<String> {
        let seg = encode_segment(&id)?;
        let val = self
            .client
            .post_json(
                &format!("/api/life/tasks/{seg}/archive"),
                &json!({ "note_path": note_path }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Change a Liberado task's due date by id. An archived task is not found. This does not edit the vault."
    )]
    async fn life_snooze_task(
        &self,
        id: String,
        due_date: String,
        note_path: Option<String>,
    ) -> McpResult<String> {
        let seg = encode_segment(&id)?;
        let val = self
            .client
            .post_json(
                &format!("/api/life/tasks/{seg}/snooze"),
                &json!({ "due_date": due_date, "note_path": note_path }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Edit a Liberado task by id: text, due date, scheduled date, or priority. Omitted fields stay as they are. An empty string clears a date or priority. An archived task is not found. This does not edit the vault."
    )]
    async fn life_update_task(
        &self,
        id: String,
        text: Option<String>,
        #[description("YYYY-MM-DD, or an empty string to clear")] due_date: Option<String>,
        #[description("YYYY-MM-DD, or an empty string to clear")] scheduled_date: Option<String>,
        #[description(
            "highest, high, medium, normal, low, or lowest; an empty string or normal clears"
        )]
        priority: Option<String>,
        note_path: Option<String>,
    ) -> McpResult<String> {
        let seg = encode_segment(&id)?;
        let mut body = Map::new();
        if let Some(text) = text {
            body.insert("text".into(), json!(text));
        }
        if let Some(due_date) = due_date {
            body.insert("due_date".into(), nullable_text(due_date));
        }
        if let Some(scheduled_date) = scheduled_date {
            body.insert("scheduled_date".into(), nullable_text(scheduled_date));
        }
        if let Some(priority) = priority {
            body.insert("priority".into(), nullable_text(priority));
        }
        if let Some(note_path) = note_path {
            body.insert("note_path".into(), json!(note_path));
        }
        let val = self
            .client
            .patch_json(&format!("/api/life/tasks/{seg}"), &Value::Object(body))
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(description = "List durable reminders and delivery counts from the Liberado outbox.")]
    async fn life_list_reminders(
        &self,
        status: Option<String>,
        limit: Option<u32>,
    ) -> McpResult<String> {
        let mut query = Vec::new();
        if let Some(s) = status {
            query.push(("status", s));
        }
        if let Some(l) = limit {
            query.push(("limit", l.to_string()));
        }
        let val = self
            .client
            .get_json("/api/life/reminders", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Queue a durable reminder in the Liberado outbox (survives daemon restart)."
    )]
    async fn life_create_reminder(
        &self,
        title: String,
        due_at: String,
        body: Option<String>,
        channel: Option<String>,
        target: Option<String>,
        idempotency_key: Option<String>,
    ) -> McpResult<String> {
        let val = self
            .client
            .post_json(
                "/api/life/reminders",
                &json!({
                    "title": title,
                    "body": body.unwrap_or_default(),
                    "due_at": due_at,
                    "channel": channel,
                    "target": target,
                    "idempotency_key": idempotency_key,
                }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(description = "Snooze an existing outbox reminder by a number of minutes (1..10080).")]
    async fn life_snooze_reminder(&self, id: i64, minutes: i64) -> McpResult<String> {
        let val = self
            .client
            .post_json(
                &format!("/api/life/reminders/{id}/snooze"),
                &json!({ "minutes": minutes }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "List tracked habits and their current and longest streaks from liberado.db."
    )]
    async fn life_list_habits(&self, date: Option<String>) -> McpResult<String> {
        let mut query = Vec::new();
        if let Some(d) = date {
            query.push(("date", d));
        }
        let val = self
            .client
            .get_json("/api/life/habits", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Record a daily habit check-in in liberado.db. The same habit and date is idempotent. The habits note is left unchanged."
    )]
    async fn life_checkin_habit(
        &self,
        habit: String,
        date: Option<String>,
        note: Option<String>,
    ) -> McpResult<String> {
        let val = self
            .client
            .post_json(
                "/api/life/habits/checkin",
                &json!({ "habit": habit, "date": date, "note": note }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "List completion dates for one habit from liberado.db. The date window is inclusive. An unknown or archived habit is not found."
    )]
    async fn life_habit_history(
        &self,
        habit: String,
        from: Option<String>,
        to: Option<String>,
    ) -> McpResult<String> {
        let mut query = vec![("habit", habit)];
        if let Some(start) = from {
            query.push(("from", start));
        }
        if let Some(end) = to {
            query.push(("to", end));
        }
        let val = self
            .client
            .get_json("/api/life/habits/history", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Archive a habit. The row stays in liberado.db and drops out of the list. Archiving it again changes nothing."
    )]
    async fn life_archive_habit(&self, habit: String) -> McpResult<String> {
        let val = self
            .client
            .post_json("/api/life/habits/archive", &json!({ "habit": habit }))
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Replace a habit's local reminder times. Each time is HH:MM. An empty list clears reminders."
    )]
    async fn life_set_habit_reminders(
        &self,
        habit: String,
        times: Vec<String>,
    ) -> McpResult<String> {
        let val = self
            .client
            .put_json(
                "/api/life/habits/reminders",
                &json!({ "habit": habit, "times": times }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "List due days for one habit through the life API. from and to are inclusive YYYY-MM-DD dates, at most 366 days. A habit with no rule has an empty list. Clock times stay on life_set_habit_reminders."
    )]
    async fn life_habit_due_days(
        &self,
        habit: String,
        from: String,
        to: String,
    ) -> McpResult<String> {
        let query = vec![("habit", habit), ("from", from), ("to", to)];
        let val = self
            .client
            .get_json("/api/life/habits/due", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Replace a habit's recurrence rule through the life API. interval is an integer >= 1. unit is day, week, month, or year. weekdays is required for week and forbidden otherwise. end is never, on a local date, or after a count. Clock times stay on life_set_habit_reminders."
    )]
    async fn life_set_habit_recurrence(
        &self,
        habit: String,
        recurrence: Value,
    ) -> McpResult<String> {
        let val = self
            .client
            .put_json(
                "/api/life/habits/recurrence",
                &json!({ "habit": habit, "recurrence": recurrence }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Clear a habit's recurrence rule through the life API. Reminder times stay as they are."
    )]
    async fn life_clear_habit_recurrence(&self, habit: String) -> McpResult<String> {
        let val = self
            .client
            .delete_json("/api/life/habits/recurrence", &json!({ "habit": habit }))
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(description = "List upcoming Full Calendar events from the Obsidian vault.")]
    async fn life_list_events(
        &self,
        from_date: Option<String>,
        days: Option<i64>,
    ) -> McpResult<String> {
        let mut query = Vec::new();
        if let Some(f) = from_date {
            query.push(("from_date", f));
        }
        if let Some(d) = days {
            query.push(("days", d.to_string()));
        }
        let val = self
            .client
            .get_json("/api/life/events", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(description = "Create a Full Calendar event note in the Obsidian vault.")]
    #[allow(clippy::too_many_arguments)]
    async fn life_create_event(
        &self,
        title: String,
        date: String,
        end_date: Option<String>,
        start_time: Option<String>,
        end_time: Option<String>,
        all_day: Option<bool>,
        notes: Option<String>,
        idempotency_key: Option<String>,
    ) -> McpResult<String> {
        let val = self
            .client
            .post_json(
                "/api/life/events",
                &json!({
                    "title": title,
                    "date": date,
                    "end_date": end_date,
                    "start_time": start_time,
                    "end_time": end_time,
                    "all_day": all_day,
                    "notes": notes,
                    "idempotency_key": idempotency_key,
                }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(description = "Read the Obsidian daily note for today or a specified YYYY-MM-DD date.")]
    async fn life_read_daily_note(&self, date: Option<String>) -> McpResult<String> {
        let mut query = Vec::new();
        if let Some(d) = date {
            query.push(("date", d));
        }
        let val = self
            .client
            .get_json("/api/life/daily", &query)
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }

    #[tool(
        description = "Append text to the Obsidian daily note (optionally under a ## heading and idempotent via idempotency_key)."
    )]
    async fn life_append_daily_note(
        &self,
        text: String,
        date: Option<String>,
        heading: Option<String>,
        idempotency_key: Option<String>,
    ) -> McpResult<String> {
        let val = self
            .client
            .post_json(
                "/api/life/daily/append",
                &json!({
                    "text": text,
                    "date": date,
                    "heading": heading,
                    "idempotency_key": idempotency_key,
                }),
            )
            .await
            .map_err(map_err)?;
        to_pretty_json(&val)
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Stdout carries the MCP JSON-RPC protocol stream; logs must go to stderr.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let client = LifeClient::from_process_env()?;
    tracing::info!("liberado-life-mcp starting");
    LifeMcpServer::from_client(client).run_stdio().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use client::resolve_api_base;
    use turbomcp::prelude::McpTestClient;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn resolve_api_base_rejects_userinfo_and_paths() {
        assert_eq!(resolve_api_base(None).unwrap(), "http://127.0.0.1:4201");
        assert_eq!(
            resolve_api_base(Some("https://liberado.ts.net:4201/")).unwrap(),
            "https://liberado.ts.net:4201"
        );
        assert!(resolve_api_base(Some("http://user:pass@127.0.0.1:4201")).is_err());
        assert!(resolve_api_base(Some("http://127.0.0.1:4201/api")).is_err());
    }

    #[tokio::test]
    async fn mcp_server_advertises_all_20_tools_and_sends_bearer_token() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/life/tasks"))
            .and(header("authorization", "Bearer test-life-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {
                    "id": "lib-12345678",
                    "has_stable_id": true,
                    "text": "Walk dog",
                    "status": "open",
                    "note_path": "Tasks/Inbox.md",
                    "recurring": false
                }
            ])))
            .mount(&mock)
            .await;

        let client = LifeClient::new(mock.uri(), Some("test-life-token".into())).unwrap();
        let mcp = McpTestClient::new(LifeMcpServer::from_client(client));
        assert_eq!(mcp.server_info().name, "liberado-life");
        for tool in [
            "life_list_tasks",
            "life_create_task",
            "life_complete_task",
            "life_reopen_task",
            "life_archive_task",
            "life_snooze_task",
            "life_update_task",
            "life_list_reminders",
            "life_create_reminder",
            "life_snooze_reminder",
            "life_list_habits",
            "life_checkin_habit",
            "life_habit_history",
            "life_habit_due_days",
            "life_archive_habit",
            "life_set_habit_reminders",
            "life_set_habit_recurrence",
            "life_clear_habit_recurrence",
            "life_list_events",
            "life_create_event",
            "life_read_daily_note",
            "life_append_daily_note",
        ] {
            mcp.assert_tool_exists(tool);
        }

        let res = mcp.call_tool("life_list_tasks", json!({})).await.unwrap();
        let body: Value = serde_json::from_str(res.first_text().unwrap()).unwrap();
        assert_eq!(body[0]["id"], "lib-12345678");
    }

    #[tokio::test]
    async fn update_task_tool_patches_given_fields_and_clears_empty_dates() {
        let mock = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/api/life/tasks/lib-12345678"))
            .and(header("authorization", "Bearer test-life-token"))
            .and(body_json(json!({
                "text": "Walk the dog",
                "due_date": "2026-12-09",
                "scheduled_date": null
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "task": {
                    "id": "lib-12345678",
                    "has_stable_id": true,
                    "text": "Walk the dog",
                    "status": "open",
                    "note_path": "Tasks/Inbox.md",
                    "due_date": "2026-12-09",
                    "recurring": false
                }
            })))
            .expect(1)
            .mount(&mock)
            .await;

        let client = LifeClient::new(mock.uri(), Some("test-life-token".into())).unwrap();
        let mcp = McpTestClient::new(LifeMcpServer::from_client(client));
        let res = mcp
            .call_tool(
                "life_update_task",
                json!({
                    "id": "lib-12345678",
                    "text": "Walk the dog",
                    "due_date": "2026-12-09",
                    "scheduled_date": ""
                }),
            )
            .await
            .unwrap();
        let body: Value = serde_json::from_str(res.first_text().unwrap()).unwrap();
        assert_eq!(body["task"]["text"], "Walk the dog");
        assert_eq!(body["task"]["due_date"], "2026-12-09");
    }

    #[test]
    fn update_task_tool_declaration_matches_the_http_tool_schema() {
        let client = LifeClient::new("http://127.0.0.1:4201".into(), None).unwrap();
        let mcp = McpTestClient::new(LifeMcpServer::from_client(client));
        let stdio = serde_json::to_value(mcp.assert_tool_exists("life_update_task")).unwrap();
        let http = liberado_life::tool_schemas()
            .into_iter()
            .find(|tool| tool["name"] == "life_update_task")
            .expect("HTTP life_update_task schema");
        assert_eq!(http, stdio);
    }

    #[tokio::test]
    async fn habit_history_tool_calls_the_history_route() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/life/habits/history"))
            .and(query_param("habit", "Morning Walk"))
            .and(query_param("from", "2026-12-01"))
            .and(query_param("to", "2026-12-02"))
            .and(header("authorization", "Bearer test-life-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "habit": "Morning Walk",
                "completions": [{
                    "date": "2026-12-01",
                    "recorded_at": "2026-12-02T18:00:00Z"
                }]
            })))
            .expect(1)
            .mount(&mock)
            .await;

        let client = LifeClient::new(mock.uri(), Some("test-life-token".into())).unwrap();
        let mcp = McpTestClient::new(LifeMcpServer::from_client(client));
        let res = mcp
            .call_tool(
                "life_habit_history",
                json!({ "habit": "Morning Walk", "from": "2026-12-01", "to": "2026-12-02" }),
            )
            .await
            .unwrap();
        let body: Value = serde_json::from_str(res.first_text().unwrap()).unwrap();
        assert_eq!(body["habit"], "Morning Walk");
        assert_eq!(body["completions"][0]["date"], "2026-12-01");
    }

    #[tokio::test]
    async fn recurrence_tools_call_the_life_routes() {
        let mock = MockServer::start().await;
        let rule = json!({
            "interval": 1,
            "unit": "day",
            "end": { "type": "never" }
        });
        Mock::given(method("PUT"))
            .and(path("/api/life/habits/recurrence"))
            .and(header("authorization", "Bearer test-life-token"))
            .and(body_json(
                json!({ "habit": "Sample", "recurrence": rule.clone() }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "habit": "Sample",
                "recurrence": rule.clone()
            })))
            .expect(1)
            .mount(&mock)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/api/life/habits/recurrence"))
            .and(header("authorization", "Bearer test-life-token"))
            .and(body_json(json!({ "habit": "Sample" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "habit": "Sample",
                "recurrence": null
            })))
            .expect(1)
            .mount(&mock)
            .await;

        let client = LifeClient::new(mock.uri(), Some("test-life-token".into())).unwrap();
        let mcp = McpTestClient::new(LifeMcpServer::from_client(client));
        let set = mcp
            .call_tool(
                "life_set_habit_recurrence",
                json!({ "habit": "Sample", "recurrence": rule }),
            )
            .await
            .unwrap();
        let set_body: Value = serde_json::from_str(set.first_text().unwrap()).unwrap();
        assert_eq!(set_body["recurrence"]["unit"], "day");
        let cleared = mcp
            .call_tool("life_clear_habit_recurrence", json!({ "habit": "Sample" }))
            .await
            .unwrap();
        let cleared_body: Value = serde_json::from_str(cleared.first_text().unwrap()).unwrap();
        assert!(cleared_body["recurrence"].is_null());
    }

    #[tokio::test]
    async fn due_tool_calls_the_life_route() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/life/habits/due"))
            .and(query_param("habit", "Walk"))
            .and(query_param("from", "2026-12-01"))
            .and(query_param("to", "2026-12-20"))
            .and(header("authorization", "Bearer test-life-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "habit": "Walk",
                "from": "2026-12-01",
                "to": "2026-12-20",
                "due": ["2026-12-04", "2026-12-14"]
            })))
            .expect(1)
            .mount(&mock)
            .await;

        let client = LifeClient::new(mock.uri(), Some("test-life-token".into())).unwrap();
        let mcp = McpTestClient::new(LifeMcpServer::from_client(client));
        let res = mcp
            .call_tool(
                "life_habit_due_days",
                json!({ "habit": "Walk", "from": "2026-12-01", "to": "2026-12-20" }),
            )
            .await
            .unwrap();
        let body: Value = serde_json::from_str(res.first_text().unwrap()).unwrap();
        assert_eq!(body["habit"], "Walk");
        assert_eq!(body["due"][0], "2026-12-04");
    }

    #[test]
    fn encode_segment_and_error_helpers_validate_identifiers() {
        assert_eq!(encode_segment(" lib-12345678 ").unwrap(), "lib-12345678");
        assert_eq!(encode_segment("^lib-12345678").unwrap(), "^lib-12345678");
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "a?b",
            "a#b",
            "%2e%2e\\reminders\\5",
            "../reminders/5",
        ] {
            assert!(encode_segment(bad).is_err(), "expected error for {bad:?}");
        }

        let _ = map_err(ClientError::Invalid("bad".into()));
        let _ = map_err(ClientError::Http(400, "bad req".into()));
        let _ = map_err(ClientError::Http(500, "server".into()));
        assert!(
            to_pretty_json(&json!({"ok": true}))
                .unwrap()
                .contains("true")
        );
    }
}
