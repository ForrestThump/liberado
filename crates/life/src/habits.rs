//! Habits domain: Markdown-backed check-ins with deterministic streak calculation.
//!
//! Stored in `config.habits_file` (default `Life/Habits/Habits.md`) as human-editable sections:
//! ```markdown
//! # Habits
//!
//! ## Morning Walk
//! - 2026-11-28 ✅
//! - 2026-11-29 ✅ 30 min outside
//! ```

use std::collections::BTreeMap;

use jiff::Span;
use jiff::civil::Date;
use liberado_common::WriteProvenance;
use serde::{Deserialize, Serialize};

use crate::error::{LifeError, LifeResult};
use crate::store::{CasDecision, LifeService, normalize_rel_path, parse_ymd};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HabitStatus {
    pub habit: String,
    pub current_streak: u32,
    pub longest_streak: u32,
    pub checked_in_today: bool,
    pub total_checkins: usize,
    pub recent_dates: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct CheckinHabitRequest {
    pub habit: String,
    /// Optional `YYYY-MM-DD`; defaults to operator local today.
    pub date: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CheckinHabitResponse {
    pub already_checked_in: bool,
    pub date: String,
    pub status: HabitStatus,
}

#[derive(Debug, Clone)]
struct HabitSection {
    name: String,
    entries: BTreeMap<Date, Option<String>>,
}

impl LifeService {
    pub async fn list_habits(&self, reference_date: Option<&str>) -> LifeResult<Vec<HabitStatus>> {
        let today = match reference_date {
            Some(raw) => parse_ymd(raw)?,
            None => self.today_local(),
        };
        let path = normalize_rel_path(&self.config().habits_file)?;
        let Some(content) = self.vault().read_optional(&path).await? else {
            return Ok(Vec::new());
        };
        let sections = parse_habit_sections(&content);
        Ok(sections
            .into_iter()
            .map(|sec| summarize_habit(&sec, today))
            .collect())
    }

    pub async fn checkin_habit(
        &self,
        req: &CheckinHabitRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<CheckinHabitResponse> {
        let habit_name = validate_single_line(&req.habit, "habit name")?;
        let date = match req.date.as_deref() {
            Some(raw) => parse_ymd(raw)?,
            None => self.today_local(),
        };
        let note = match req.note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(text) => Some(validate_single_line(text, "habit note")?),
            None => None,
        };
        let today = self.today_local();
        let path = normalize_rel_path(&self.config().habits_file)?;

        self.update_note_cas(&path, provenance, |current| {
            let (updated, already) =
                upsert_habit_checkin(current, &habit_name, date, note.as_deref());
            let effective = updated.as_deref().or(current).unwrap_or("");
            let sections = parse_habit_sections(effective);
            let status = sections
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(&habit_name))
                .map(|sec| summarize_habit(sec, today))
                .ok_or_else(|| LifeError::Internal("habit section missing after update".into()))?;
            let resp = CheckinHabitResponse {
                already_checked_in: already,
                date: date.to_string(),
                status,
            };
            match updated {
                Some(content) => Ok(CasDecision::Write {
                    content,
                    value: resp,
                }),
                None => Ok(CasDecision::NoChange(resp)),
            }
        })
        .await
    }
}

fn validate_single_line(raw: &str, field: &str) -> LifeResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LifeError::BadRequest(format!("{field} must not be empty")));
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(LifeError::BadRequest(format!(
            "{field} must be a single line"
        )));
    }
    Ok(trimmed.to_string())
}

fn parse_habit_sections(content: &str) -> Vec<HabitSection> {
    let mut sections: Vec<HabitSection> = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            let name = heading.trim();
            if !name.is_empty() {
                sections.push(HabitSection {
                    name: name.to_string(),
                    entries: BTreeMap::new(),
                });
            }
            continue;
        }
        if let Some(current) = sections.last_mut()
            && let Some((date, note)) = parse_checkin_line(trimmed)
        {
            current.entries.insert(date, note);
        }
    }
    sections
}

fn parse_checkin_line(trimmed: &str) -> Option<(Date, Option<String>)> {
    let body = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))?;
    let mut parts = body.splitn(2, char::is_whitespace);
    let date_token = parts.next()?;
    let date = date_token.parse::<Date>().ok()?;
    let tail = parts.next().unwrap_or("").trim();
    let after_mark = strip_completion_mark(tail)?;
    let note_part = after_mark.trim();
    let note = if note_part.is_empty() {
        None
    } else {
        Some(note_part.to_string())
    };
    Some((date, note))
}

fn strip_completion_mark(tail: &str) -> Option<&str> {
    for mark in ["✅", "[x]", "[X]"] {
        if let Some(rest) = tail.strip_prefix(mark)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            return Some(rest);
        }
    }
    None
}

fn format_checkin_line(date: Date, note: Option<&str>) -> String {
    match note {
        Some(text) => format!("- {date} ✅ {text}"),
        None => format!("- {date} ✅"),
    }
}

/// Surgically insert or update a single habit check-in line while preserving all custom titles,
/// frontmatter, prose, comments, and unchecked/planned bullets verbatim.
fn upsert_habit_checkin(
    current: Option<&str>,
    habit_name: &str,
    date: Date,
    note: Option<&str>,
) -> (Option<String>, bool) {
    let new_line = format_checkin_line(date, note);
    let Some(content) = current.filter(|s| !s.trim().is_empty()) else {
        return (
            Some(format!("# Habits\n\n## {habit_name}\n{new_line}\n")),
            false,
        );
    };

    let lines: Vec<&str> = content.lines().collect();
    let Some((start, end)) = find_section_bounds(&lines, habit_name) else {
        let mut out = content.to_string();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
        out.push_str(&format!("## {habit_name}\n{new_line}\n"));
        return (Some(out), false);
    };

    let (mut owned, changed, already) =
        apply_section_checkin(&lines, start, end, date, note, &new_line);
    if !changed {
        return (None, true);
    }
    let mut rendered = owned.join("\n");
    if content.ends_with('\n') || !owned.is_empty() {
        rendered.push('\n');
    }
    owned.clear();
    (Some(rendered), already)
}

fn find_section_bounds(lines: &[&str], habit_name: &str) -> Option<(usize, usize)> {
    let start = lines.iter().position(|line| {
        line.trim()
            .strip_prefix("## ")
            .is_some_and(|h| h.trim().eq_ignore_ascii_case(habit_name))
    })?;
    let end = lines[start + 1..]
        .iter()
        .position(|line| {
            let t = line.trim();
            t.starts_with("## ") || t.starts_with("# ")
        })
        .map_or(lines.len(), |offset| start + 1 + offset);
    Some((start, end))
}

fn apply_section_checkin(
    lines: &[&str],
    start: usize,
    end: usize,
    date: Date,
    note: Option<&str>,
    new_line: &str,
) -> (Vec<String>, bool, bool) {
    let mut owned: Vec<String> = lines.iter().map(|s| (*s).to_string()).collect();
    let mut insert_at = start + 1;
    for (idx, line) in lines.iter().enumerate().take(end).skip(start + 1) {
        let Some((entry_date, entry_note)) = parse_checkin_line(line.trim()) else {
            continue;
        };
        if entry_date == date {
            if entry_note.as_deref() == note {
                return (owned, false, true);
            }
            owned[idx] = new_line.to_string();
            return (owned, true, true);
        }
        if entry_date < date {
            insert_at = idx + 1;
        }
    }
    owned.insert(insert_at, new_line.to_string());
    (owned, true, false)
}

fn summarize_habit(section: &HabitSection, today: Date) -> HabitStatus {
    let dates: Vec<Date> = section.entries.keys().copied().collect();
    let checked_in_today = section.entries.contains_key(&today);
    let current_streak = compute_current_streak(&dates, today);
    let longest_streak = compute_longest_streak(&dates);
    let recent_dates: Vec<String> = dates
        .iter()
        .rev()
        .take(14)
        .map(ToString::to_string)
        .collect();
    HabitStatus {
        habit: section.name.clone(),
        current_streak,
        longest_streak,
        checked_in_today,
        total_checkins: dates.len(),
        recent_dates,
    }
}

fn compute_current_streak(sorted_dates: &[Date], today: Date) -> u32 {
    let yesterday = prev_day(today);
    let mut cursor = if sorted_dates.binary_search(&today).is_ok() {
        today
    } else if yesterday.is_some_and(|y| sorted_dates.binary_search(&y).is_ok()) {
        yesterday.unwrap_or(today)
    } else {
        return 0;
    };
    let mut streak = 0u32;
    while sorted_dates.binary_search(&cursor).is_ok() {
        streak += 1;
        let Some(prev) = prev_day(cursor) else {
            break;
        };
        cursor = prev;
    }
    streak
}

fn compute_longest_streak(sorted_dates: &[Date]) -> u32 {
    let mut best = 0u32;
    let mut run = 0u32;
    let mut prev: Option<Date> = None;
    for &date in sorted_dates {
        let consecutive = prev.and_then(next_day) == Some(date);
        run = if consecutive { run + 1 } else { 1 };
        if run > best {
            best = run;
        }
        prev = Some(date);
    }
    best
}

fn prev_day(date: Date) -> Option<Date> {
    date.checked_sub(Span::new().days(1)).ok()
}

fn next_day(date: Date) -> Option<Date> {
    date.checked_add(Span::new().days(1)).ok()
}
