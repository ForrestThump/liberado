//! Live working-memory provider for personal chat turns.
//!
//! Assembles a compact, ~2 KB snapshot from `<vault>/USER.md` (if present) plus today's
//! top open tasks, habits, and pending reminders from [`LifeService`] (`liberado.db`).

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use liberado_life::{LifeService, ListRemindersQuery, ListTasksQuery};
use liberado_main_agent::{
    DEFAULT_WORKING_MEMORY_MAX_BYTES, WorkingMemoryProvider, format_working_memory,
};

const MAX_USER_MD_BYTES: usize = 700;

/// Reads `<vault>/USER.md` and live `LifeService` state to build each turn's working memory.
pub struct LifeWorkingMemoryProvider {
    vault_path: PathBuf,
    life: Option<Arc<LifeService>>,
    max_bytes: usize,
}

impl LifeWorkingMemoryProvider {
    pub fn new(vault_path: PathBuf, life: Option<Arc<LifeService>>) -> Self {
        Self {
            vault_path,
            life,
            max_bytes: DEFAULT_WORKING_MEMORY_MAX_BYTES,
        }
    }

    fn read_user_md(&self) -> Option<String> {
        let candidates = [
            self.vault_path.join("USER.md"),
            self.vault_path.join("memory").join("USER.md"),
        ];
        for path in candidates {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Some(clip_utf8(trimmed, MAX_USER_MD_BYTES));
                }
            }
        }
        None
    }
}

#[async_trait]
impl WorkingMemoryProvider for LifeWorkingMemoryProvider {
    async fn snapshot(&self, _person: Option<&str>) -> Option<String> {
        let user_md = self.read_user_md();
        let mut sections: Vec<(&str, String)> = Vec::new();
        if let Some(life) = &self.life {
            if let Some(tasks) = summarize_top_tasks(life).await {
                sections.push(("Top Open Tasks", tasks));
            }
            if let Some(habits) = summarize_habits(life).await {
                sections.push(("Habits", habits));
            }
            if let Some(reminders) = summarize_reminders(life).await {
                sections.push(("Upcoming Reminders", reminders));
            }
        }
        format_working_memory(user_md.as_deref(), &sections, self.max_bytes)
    }
}

async fn summarize_top_tasks(life: &LifeService) -> Option<String> {
    let list = match life
        .list_tasks(&ListTasksQuery {
            status: Some("open".into()),
            note_path: None,
            limit: Some(5),
            offset: None,
        })
        .await
    {
        Ok(list) => list,
        Err(error) => {
            tracing::warn!(%error, "working memory: failed to list open tasks");
            return None;
        }
    };
    if list.is_empty() {
        return None;
    }
    let lines: Vec<String> = list
        .iter()
        .map(|t| {
            let due = t
                .due_date
                .as_deref()
                .map(|d| format!(" [due {d}]"))
                .unwrap_or_default();
            format!("- {} ({}){due}", t.text, t.id)
        })
        .collect();
    Some(lines.join("\n"))
}

async fn summarize_habits(life: &LifeService) -> Option<String> {
    let list = match life.list_habits(None).await {
        Ok(list) => list,
        Err(error) => {
            tracing::warn!(%error, "working memory: failed to list habits");
            return None;
        }
    };
    if list.is_empty() {
        return None;
    }
    let lines: Vec<String> = list
        .iter()
        .take(5)
        .map(|h| {
            let status = if h.checked_in_today {
                "done today"
            } else {
                "pending"
            };
            format!("- {} ({status}, streak: {})", h.habit, h.current_streak)
        })
        .collect();
    Some(lines.join("\n"))
}

async fn summarize_reminders(life: &LifeService) -> Option<String> {
    let list = match life.list_reminders(&ListRemindersQuery {
        status: Some("pending".into()),
        limit: Some(3),
    }) {
        Ok(list) => list,
        Err(error) => {
            tracing::warn!(%error, "working memory: failed to list reminders");
            return None;
        }
    };
    if list.reminders.is_empty() {
        return None;
    }
    let lines: Vec<String> = list
        .reminders
        .iter()
        .map(|r| format!("- {} ({})", r.title, r.state))
        .collect();
    Some(lines.join("\n"))
}

fn clip_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_user_md_from_vault_even_without_life_service() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("USER.md"),
            "Name: Forrest\nPrefers short, calm steps.",
        )
        .unwrap();
        let provider = LifeWorkingMemoryProvider::new(dir.path().to_path_buf(), None);
        let snap = provider
            .snapshot(None)
            .await
            .expect("working memory snapshot");
        assert!(snap.contains("Name: Forrest"));
        assert!(snap.len() <= DEFAULT_WORKING_MEMORY_MAX_BYTES);
    }
}
