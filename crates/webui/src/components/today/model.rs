//! Pure view-model and ADHD-focused sorting/formatting helpers for the WebUI Today view.

use serde::{Deserialize, Serialize};

/// Maximum tasks shown in the primary "Now & Next" card before the backlog toggle.
pub const NOW_TASK_LIMIT: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodayTask {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub recurring: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodayHabit {
    pub habit: String,
    pub current_streak: u32,
    pub longest_streak: u32,
    pub checked_in_today: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodayReminder {
    pub id: i64,
    pub title: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentChatSummary {
    pub id: String,
    pub title: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodaySnapshot {
    pub date: String,
    #[serde(default)]
    pub now_tasks: Vec<TodayTask>,
    #[serde(default)]
    pub total_open_tasks: usize,
    #[serde(default)]
    pub habits: Vec<TodayHabit>,
    #[serde(default)]
    pub reminders: Vec<TodayReminder>,
    #[serde(default)]
    pub recent_chats: Vec<RecentChatSummary>,
    #[serde(default)]
    pub daily_note_excerpt: Option<String>,
}

/// Partition tasks into the focused "Now & Next" slice (at most [`NOW_TASK_LIMIT`]) and the
/// count hidden behind the backlog toggle so ADHD users never face an overwhelming wall.
pub fn visible_tasks(tasks: &[TodayTask], show_all: bool) -> (&[TodayTask], usize) {
    if show_all || tasks.len() <= NOW_TASK_LIMIT {
        (tasks, 0)
    } else {
        (&tasks[..NOW_TASK_LIMIT], tasks.len() - NOW_TASK_LIMIT)
    }
}

/// Compute tomorrow's `YYYY-MM-DD` string from `today` (`YYYY-MM-DD`) for one-tap snooze.
pub fn tomorrow_ymd(today: &str) -> Option<String> {
    let parsed: jiff::civil::Date = today.trim().parse().ok()?;
    let next = parsed.tomorrow().ok()?;
    Some(next.to_string())
}

/// Build the prefilled prompt when the user taps "5-min step" on a task.
pub fn breakdown_prompt(task: &TodayTask) -> String {
    format!(
        "Break this task into one concrete 5-minute starter step (keep it short): {}",
        task.text.trim()
    )
}

/// Compact summary badge for the Habits card header ("2 of 4 done today").
pub fn habits_progress_label(habits: &[TodayHabit]) -> String {
    if habits.is_empty() {
        return "No habits tracked yet".into();
    }
    let done = habits.iter().filter(|h| h.checked_in_today).count();
    format!("{done} of {} done today", habits.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tasks(n: usize) -> Vec<TodayTask> {
        (0..n)
            .map(|i| TodayTask {
                id: format!("lib-{i:08x}"),
                text: format!("Task {i}"),
                due_date: None,
                priority: None,
                recurring: false,
            })
            .collect()
    }

    #[test]
    fn visible_tasks_caps_to_three_by_default_and_shows_all_when_expanded() {
        let tasks = sample_tasks(7);
        let (shown, hidden) = visible_tasks(&tasks, false);
        assert_eq!(shown.len(), NOW_TASK_LIMIT);
        assert_eq!(hidden, 4);

        let (all, hidden_all) = visible_tasks(&tasks, true);
        assert_eq!(all.len(), 7);
        assert_eq!(hidden_all, 0);
    }

    #[test]
    fn tomorrow_ymd_handles_month_and_year_rollover() {
        assert_eq!(tomorrow_ymd("2026-12-25").as_deref(), Some("2026-12-26"));
        assert_eq!(tomorrow_ymd("2026-12-31").as_deref(), Some("2027-01-01"));
        assert_eq!(tomorrow_ymd("not-a-date"), None);
    }

    #[test]
    fn breakdown_prompt_and_habit_progress_are_concise() {
        let t = TodayTask {
            id: "lib-1".into(),
            text: "File quarterly taxes".into(),
            ..Default::default()
        };
        assert!(breakdown_prompt(&t).contains("5-minute starter step"));
        assert!(breakdown_prompt(&t).contains("File quarterly taxes"));

        assert_eq!(habits_progress_label(&[]), "No habits tracked yet");
        let habits = vec![
            TodayHabit {
                habit: "Walk".into(),
                current_streak: 3,
                longest_streak: 5,
                checked_in_today: true,
            },
            TodayHabit {
                habit: "Water".into(),
                current_streak: 0,
                longest_streak: 2,
                checked_in_today: false,
            },
        ];
        assert_eq!(habits_progress_label(&habits), "1 of 2 done today");
    }
}
