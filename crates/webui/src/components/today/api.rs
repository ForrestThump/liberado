//! HTTP helpers for the WebUI Today view (`/api/life/today` and one-tap actions).

use serde_json::json;

use super::model::TodaySnapshot;

pub async fn fetch_today(api_base: &str) -> Result<TodaySnapshot, String> {
    let url = format!("{api_base}/api/life/today");
    let resp = crate::http::get(&url)
        .await
        .map_err(|e| format!("Could not load Today view: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Today view returned HTTP {}", resp.status()));
    }
    resp.json::<TodaySnapshot>()
        .await
        .map_err(|e| format!("Invalid Today payload: {e}"))
}

pub async fn capture_task(api_base: &str, text: &str) -> Result<(), String> {
    post_ok(
        &format!("{api_base}/api/life/tasks"),
        &json!({ "text": text.trim() }),
    )
    .await
}

pub async fn capture_daily_note(api_base: &str, text: &str) -> Result<(), String> {
    post_ok(
        &format!("{api_base}/api/life/daily-note"),
        &json!({ "text": format!("- {}", text.trim()) }),
    )
    .await
}

pub async fn complete_task(api_base: &str, id: &str) -> Result<(), String> {
    post_ok(
        &format!("{api_base}/api/life/tasks/{id}/complete"),
        &json!({}),
    )
    .await
}

pub async fn snooze_task(api_base: &str, id: &str, due_date: &str) -> Result<(), String> {
    post_ok(
        &format!("{api_base}/api/life/tasks/{id}/snooze"),
        &json!({ "due_date": due_date }),
    )
    .await
}

pub async fn checkin_habit(api_base: &str, habit: &str) -> Result<(), String> {
    post_ok(
        &format!("{api_base}/api/life/habits/checkin"),
        &json!({ "habit": habit }),
    )
    .await
}

pub async fn snooze_reminder(api_base: &str, id: i64, minutes: i64) -> Result<(), String> {
    post_ok(
        &format!("{api_base}/api/life/reminders/{id}/snooze"),
        &json!({ "minutes": minutes }),
    )
    .await
}

async fn post_ok(url: &str, body: &serde_json::Value) -> Result<(), String> {
    let resp = crate::http::post_json(url, body)
        .await
        .map_err(|e| format!("Request failed: {e}"))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("Action failed (HTTP {})", resp.status()))
    }
}
