//! `[life]` configuration: Obsidian-relative paths for the five life domains.
//!
//! Defaults follow standard Obsidian conventions and can be overridden in
//! `topology.toml` to match any personal vault layout.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

pub const DEFAULT_TASKS_INBOX: &str = "Tasks/Inbox.md";
pub const DEFAULT_HABITS_FILE: &str = "Life/Habits/Habits.md";
pub const DEFAULT_CALENDAR_DIR: &str = "calendar";
pub const DEFAULT_DAILY_NOTE_PATTERN: &str = "Journal/{YYYY}/{MM}/{DD}.md";

/// Vault-relative paths for the five life domains (`[life]` in `topology.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LifeConfig {
    /// Default source path stored on a new task when the caller omits `note_path`.
    /// The task row is in `liberado.db`. This file is not the task database.
    pub tasks_inbox: String,
    /// Vault path of the habits note. Check-ins are rows in `liberado.db`.
    /// The note is left in place and is not the record.
    pub habits_file: String,
    /// Vault-relative directory holding Full Calendar event notes.
    pub calendar_dir: String,
    /// Vault-relative template for daily notes. Supports `{YYYY}`, `{MM}`, `{DD}`, and `{date}`.
    pub daily_note_pattern: String,
}

impl Default for LifeConfig {
    fn default() -> Self {
        Self {
            tasks_inbox: DEFAULT_TASKS_INBOX.to_string(),
            habits_file: DEFAULT_HABITS_FILE.to_string(),
            calendar_dir: DEFAULT_CALENDAR_DIR.to_string(),
            daily_note_pattern: DEFAULT_DAILY_NOTE_PATTERN.to_string(),
        }
    }
}

impl LifeConfig {
    /// Return validation errors for any `[life]` path that is empty or escapes the vault root.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (field, value) in [
            ("life.tasks_inbox", self.tasks_inbox.as_str()),
            ("life.habits_file", self.habits_file.as_str()),
            ("life.calendar_dir", self.calendar_dir.as_str()),
            ("life.daily_note_pattern", self.daily_note_pattern.as_str()),
        ] {
            if let Err(msg) = validate_relative_vault_setting(field, value) {
                out.push(msg);
            }
        }
        out
    }
}

fn validate_relative_vault_setting(field: &str, raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(format!("{field} must be vault-relative, got '{raw}'"));
    }
    let normalized = trimmed.replace('\\', "/");
    for segment in normalized.split('/') {
        if segment == ".." {
            return Err(format!("{field} must not contain '..': '{raw}'"));
        }
    }
    for component in Path::new(trimmed).components() {
        if matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(format!("{field} must stay inside the vault: '{raw}'"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(LifeConfig::default().problems().is_empty());
    }

    #[test]
    fn rejects_traversal_rooted_and_empty_paths() {
        let cfg = LifeConfig {
            tasks_inbox: "../escape.md".into(),
            habits_file: "/abs/habits.md".into(),
            calendar_dir: "   ".into(),
            daily_note_pattern: "Journal/..\\escape.md".into(),
        };
        let problems = cfg.problems();
        assert_eq!(problems.len(), 4, "expected 4 problems, got {problems:?}");
    }
}
