//! Automatic, byte-capped working memory injected at the start of every chat turn.
//!
//! Solves ADHD working-memory drops without bloating context: a small (~2 KB) transient system
//! block carries `USER.md` preferences plus today's live tasks, habits, and upcoming reminders.
//! Because it is injected as a transient system message, it always stays fresh and never
//! duplicates into persisted conversation history.

use async_trait::async_trait;

/// Default maximum byte budget for the working-memory system block.
pub const DEFAULT_WORKING_MEMORY_MAX_BYTES: usize = 2048;

/// Composition-root hook that builds a fresh working-memory snapshot for a chat turn.
///
/// `person` reserves a per-person scoping seam (Principle 4 / future multi-user support); today's
/// single-vault deployment passes `None`.
#[async_trait]
pub trait WorkingMemoryProvider: Send + Sync {
    async fn snapshot(&self, person: Option<&str>) -> Option<String>;
}

/// Assemble `USER.md` and live structured sections into one UTF-8 safe, byte-capped block.
pub fn format_working_memory(
    user_md: Option<&str>,
    sections: &[(&str, String)],
    max_bytes: usize,
) -> Option<String> {
    if max_bytes == 0 {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(profile) = user_md.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("## User Context\n{profile}"));
    }
    for (heading, body) in sections {
        let trimmed = body.trim();
        if !trimmed.is_empty() {
            parts.push(format!("## {heading}\n{trimmed}"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    let combined = format!(
        "# Working Memory (Live Snapshot)\nUse this context naturally without asking the user to repeat it.\n\n{}",
        parts.join("\n\n")
    );
    Some(truncate_utf8(&combined, max_bytes))
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let suffix = "\n…(truncated)";
    let keep = max_bytes.saturating_sub(suffix.len());
    let mut end = keep.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_none_when_all_inputs_are_empty() {
        assert!(format_working_memory(None, &[], 2048).is_none());
        assert!(format_working_memory(Some("   "), &[("Tasks", " \n ".into())], 2048).is_none());
    }

    #[test]
    fn includes_user_md_and_live_sections_under_cap() {
        let out = format_working_memory(
            Some("Prefers short steps and gentle reminders."),
            &[
                ("Top Tasks", "- Call dentist (due today)".into()),
                ("Habits Today", "- Walk 20m (streak: 4)".into()),
            ],
            DEFAULT_WORKING_MEMORY_MAX_BYTES,
        )
        .expect("snapshot");
        assert!(out.contains("Prefers short steps"));
        assert!(out.contains("Call dentist"));
        assert!(out.contains("Walk 20m"));
        assert!(out.len() <= DEFAULT_WORKING_MEMORY_MAX_BYTES);
    }

    #[test]
    fn truncates_cleanly_at_utf8_boundary() {
        let big = "é".repeat(500);
        let out = format_working_memory(Some(&big), &[], 180).expect("truncated");
        assert!(out.len() <= 180);
        assert!(out.ends_with("…(truncated)"));
    }
}
