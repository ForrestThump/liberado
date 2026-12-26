//! ADHD-focused Today summary endpoint (`GET /api/life/today`).
//!
//! Aggregates the small, scannable state needed to start or recover focus in one request:
//! prioritized open tasks (due/overdue first), today's habits, pending reminders, recent
//! conversations ("Where was I?"), and a compact excerpt of today's daily note.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use liberado_life::{LifeTask, ListRemindersQuery, ListTasksQuery};
use serde::Serialize;

use crate::api::life::{life_err_response, require_life};
use crate::state::AppState;

const MAX_NOW_TASKS: usize = 12;
const MAX_RECENT_CHATS: usize = 5;
const MAX_EXCERPT_CHARS: usize = 360;

#[derive(Debug, Serialize)]
pub struct TodayResponse {
    pub date: String,
    pub now_tasks: Vec<LifeTask>,
    pub total_open_tasks: usize,
    pub habits: Vec<TodayHabitRow>,
    pub reminders: Vec<TodayReminderRow>,
    pub recent_chats: Vec<RecentChatRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_note_excerpt: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TodayHabitRow {
    pub habit: String,
    pub current_streak: u32,
    pub longest_streak: u32,
    pub checked_in_today: bool,
}

#[derive(Debug, Serialize)]
pub struct TodayReminderRow {
    pub id: i64,
    pub title: String,
    pub state: String,
}

#[derive(Debug, Serialize)]
pub struct RecentChatRow {
    pub id: String,
    pub title: String,
    pub updated_at: String,
}

/// `GET /api/life/today` — single-request snapshot for the WebUI Today focus view.
pub async fn life_today(State(state): State<Arc<AppState>>) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let today_date = life.today_local().to_string();
    let (now_tasks, total_open_tasks) = match load_focus_tasks(life, &today_date).await {
        Ok(pair) => pair,
        Err(err) => return life_err_response(err),
    };
    let payload = TodayResponse {
        date: today_date,
        now_tasks,
        total_open_tasks,
        habits: load_today_habits(life).await,
        reminders: load_today_reminders(life),
        recent_chats: load_recent_chats(&state).await,
        daily_note_excerpt: load_daily_note_excerpt(life).await,
    };
    (StatusCode::OK, Json(payload)).into_response()
}

async fn load_focus_tasks(
    life: &liberado_life::LifeService,
    today_date: &str,
) -> Result<(Vec<LifeTask>, usize), liberado_life::LifeError> {
    let mut open_tasks = life
        .list_tasks(&ListTasksQuery {
            status: Some("open".into()),
            note_path: None,
            limit: Some(100),
            offset: None,
        })
        .await?;
    let total = open_tasks.len();
    sort_tasks_for_focus(&mut open_tasks, today_date);
    open_tasks.truncate(MAX_NOW_TASKS);
    Ok((open_tasks, total))
}

async fn load_today_habits(life: &liberado_life::LifeService) -> Vec<TodayHabitRow> {
    life.list_habits(None)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|h| TodayHabitRow {
            habit: h.habit,
            current_streak: h.current_streak,
            longest_streak: h.longest_streak,
            checked_in_today: h.checked_in_today,
        })
        .collect()
}

fn load_today_reminders(life: &liberado_life::LifeService) -> Vec<TodayReminderRow> {
    life.list_reminders(&ListRemindersQuery {
        status: Some("pending".into()),
        limit: Some(5),
    })
    .map(|view| {
        view.reminders
            .into_iter()
            .map(|r| TodayReminderRow {
                id: r.id,
                title: r.title,
                state: r.state,
            })
            .collect()
    })
    .unwrap_or_default()
}

async fn load_daily_note_excerpt(life: &liberado_life::LifeService) -> Option<String> {
    life.read_daily_note(None)
        .await
        .ok()
        .filter(|note| note.exists)
        .and_then(|note| compact_excerpt(&note.content, MAX_EXCERPT_CHARS))
}

async fn load_recent_chats(state: &AppState) -> Vec<RecentChatRow> {
    let Some(sessions) = &state.chat else {
        return Vec::new();
    };
    let Ok(mut headers) = sessions.list().await else {
        return Vec::new();
    };
    headers.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    headers
        .into_iter()
        .take(MAX_RECENT_CHATS)
        .map(|h| RecentChatRow {
            id: h.id.to_string(),
            title: h.title.unwrap_or_else(|| "Untitled chat".into()),
            updated_at: h.created_at.to_string(),
        })
        .collect()
}

/// Rank open tasks so overdue/due-today items surface first, then higher priority, then
/// earliest due date, then stable id.
pub(crate) fn sort_tasks_for_focus(tasks: &mut [LifeTask], today: &str) {
    tasks.sort_by(|a, b| {
        task_focus_key(a, today)
            .cmp(&task_focus_key(b, today))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn task_focus_key(task: &LifeTask, today: &str) -> (u8, u8, String) {
    let due_bucket = match task.due_date.as_deref() {
        Some(d) if d <= today => 0,
        Some(_) => 1,
        None => 2,
    };
    let prio_rank = match task
        .priority
        .as_deref()
        .map(|p| p.to_ascii_lowercase())
        .as_deref()
    {
        Some("highest" | "urgent" | "p0") => 0,
        Some("high" | "p1") => 1,
        Some("medium" | "p2") => 2,
        Some("low" | "p3") => 3,
        _ => 4,
    };
    let due_sort = task
        .due_date
        .clone()
        .unwrap_or_else(|| "9999-99-99".to_string());
    (due_bucket, prio_rank, due_sort)
}

pub(crate) fn compact_excerpt(content: &str, max_chars: usize) -> Option<String> {
    let lines: Vec<&str> = content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("---"))
        .collect();
    if lines.is_empty() {
        return None;
    }
    let tail_start = lines.len().saturating_sub(4);
    let joined = lines[tail_start..].join(" · ");
    let clipped: String = joined.chars().take(max_chars).collect();
    if joined.chars().count() > max_chars {
        Some(format!("{clipped}…"))
    } else {
        Some(clipped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_task(id: &str, due: Option<&str>, prio: Option<&str>) -> LifeTask {
        LifeTask {
            id: id.into(),
            has_stable_id: true,
            text: id.into(),
            status: "open".into(),
            note_path: "tasks.md".into(),
            due_date: due.map(str::to_string),
            scheduled_date: None,
            done_date: None,
            priority: prio.map(str::to_string),
            recurring: false,
        }
    }

    #[test]
    fn focus_sort_puts_due_today_and_overdue_before_future_and_undated() {
        let mut tasks = vec![
            mk_task("undated-high", None, Some("high")),
            mk_task("future-urgent", Some("2026-12-30"), Some("highest")),
            mk_task("due-today-low", Some("2026-12-25"), Some("low")),
            mk_task("overdue-high", Some("2026-12-20"), Some("high")),
        ];
        sort_tasks_for_focus(&mut tasks, "2026-12-25");
        let order: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            order,
            vec![
                "overdue-high",
                "due-today-low",
                "future-urgent",
                "undated-high"
            ]
        );
    }

    #[test]
    fn compact_excerpt_returns_tail_lines_and_handles_empty() {
        assert!(compact_excerpt("  \n---\n ", 100).is_none());
        let text = "# Today\nFirst note\nSecond note\nThird note\nFourth note\nFifth note";
        let ex = compact_excerpt(text, 200).expect("excerpt");
        assert!(ex.contains("Fifth note"));
        assert!(!ex.contains("# Today"));
    }

    #[tokio::test]
    async fn life_today_handler_returns_snapshot_and_503_when_life_unavailable() {
        use axum::body::Body;
        use axum::http::Request;
        use liberado_common::WriteProvenance;
        use liberado_config::LifeConfig;
        use liberado_life::{CheckinHabitRequest, CreateTaskRequest, LifeService};
        use liberado_outbox::Outbox;
        use liberado_session_store::SessionStore;
        use liberado_vault::Vault;
        use serde_json::Value;
        use tower::ServiceExt;

        let dir = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionStore::open(dir.path().join("sessions")).await);
        let guard = crate::auth::ApiGuard::with_auth(crate::auth::ApiAuth::from_values(
            Some("today-test-token-0000000001"),
            &[],
        ));

        // 503 when life service is absent
        let state_no_life = AppState::for_test(sessions.clone(), None, dir.path().to_path_buf());
        let app_no_life = crate::build_app_router(&Arc::new(state_no_life), &guard);
        let resp_503 = app_no_life
            .oneshot(
                Request::builder()
                    .uri("/api/life/today")
                    .header("authorization", "Bearer today-test-token-0000000001")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp_503.status(), StatusCode::SERVICE_UNAVAILABLE);

        // 200 with real SQLite task + habit
        let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
        let vault = Vault::open("today-test", dir.path().join("vault"))
            .await
            .unwrap();
        let life = Arc::new(LifeService::new(
            vault,
            Some(outbox.clone()),
            LifeConfig::default(),
            "America/Chicago",
        ));
        life.create_task(
            &CreateTaskRequest {
                text: "Pay rent".into(),
                due_date: Some(life.today_local().to_string()),
                scheduled_date: None,
                priority: Some("high".into()),
                note_path: None,
                idempotency_key: None,
            },
            &WriteProvenance::human(),
        )
        .await
        .unwrap();
        life.checkin_habit(
            &CheckinHabitRequest {
                habit: "Walk 20m".into(),
                date: None,
                note: None,
            },
            &WriteProvenance::human(),
        )
        .await
        .unwrap();

        let mut state = AppState::for_test(sessions, None, dir.path().to_path_buf());
        state.outbox = Some(outbox);
        state.life = Some(life);
        let app = crate::build_app_router(&Arc::new(state), &guard);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/life/today")
                    .header("authorization", "Bearer today-test-token-0000000001")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["total_open_tasks"], 1);
        assert_eq!(json["now_tasks"][0]["text"], "Pay rent");
        assert_eq!(json["habits"][0]["habit"], "Walk 20m");
        assert_eq!(json["habits"][0]["checked_in_today"], true);
    }
}
