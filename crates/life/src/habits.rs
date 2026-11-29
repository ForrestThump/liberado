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
            let mut sections = current.map(parse_habit_sections).unwrap_or_default();
            let pos = sections
                .iter()
                .position(|s| s.name.eq_ignore_ascii_case(&habit_name));
            let section = match pos {
                Some(idx) => &mut sections[idx],
                None => {
                    sections.push(HabitSection {
                        name: habit_name.clone(),
                        entries: BTreeMap::new(),
                    });
                    sections
                        .last_mut()
                        .ok_or_else(|| LifeError::Internal("habit section missing".into()))?
                }
            };

            let already = section.entries.contains_key(&date);
            let unchanged = already && section.entries.get(&date) == Some(&note);
            if unchanged {
                let status = summarize_habit(section, today);
                return Ok(CasDecision::NoChange(CheckinHabitResponse {
                    already_checked_in: true,
                    date: date.to_string(),
                    status,
                }));
            }
            section.entries.insert(date, note.clone());
            let status = summarize_habit(section, today);
            let rendered = render_habit_sections(&sections);
            Ok(CasDecision::Write {
                content: rendered,
                value: CheckinHabitResponse {
                    already_checked_in: already,
                    date: date.to_string(),
                    status,
                },
            })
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
    let note_part = tail
        .strip_prefix("✅")
        .or_else(|| tail.strip_prefix("[x]"))
        .or_else(|| tail.strip_prefix("[X]"))
        .unwrap_or(tail)
        .trim();
    let note = if note_part.is_empty() {
        None
    } else {
        Some(note_part.to_string())
    };
    Some((date, note))
}

fn render_habit_sections(sections: &[HabitSection]) -> String {
    let mut out = String::from("# Habits\n");
    for section in sections {
        out.push('\n');
        out.push_str("## ");
        out.push_str(&section.name);
        out.push('\n');
        for (date, note) in &section.entries {
            out.push_str("- ");
            out.push_str(&date.to_string());
            out.push_str(" ✅");
            if let Some(text) = note {
                out.push(' ');
                out.push_str(text);
            }
            out.push('\n');
        }
    }
    out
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
