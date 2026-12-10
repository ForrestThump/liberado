//! Habits domain. The rows in `liberado.db` are the record.
//!
//! List, check-in, streak, history, archive, reminder times, recurrence, and due
//! days read and write that file. The habits note stays where it is. This module does not read it
//! and does not import it.
//!
//! A current streak is a run of consecutive days ending on the reference day,
//! or on the day before when that day is checked in and the reference day is not.

use jiff::Span;
use jiff::civil::Date;
use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::{HabitHistoryRow, HabitRecord, HabitRecurrence};
use serde::{Deserialize, Serialize};

use crate::error::{LifeError, LifeResult};
use crate::store::{LifeService, parse_ymd};
use crate::tasks::provenance_json;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HabitStatus {
    pub habit: String,
    pub current_streak: u32,
    pub longest_streak: u32,
    pub checked_in_today: bool,
    pub total_checkins: usize,
    pub recent_dates: Vec<String>,
    /// Local `HH:MM` times, in the order last written. Empty means no reminders.
    #[serde(default)]
    pub reminder_times: Vec<String>,
    /// Custom frequency. `null` means the habit has no recurrence rule.
    #[serde(default)]
    pub recurrence: Option<HabitRecurrence>,
}

#[derive(Debug, Deserialize)]
pub struct ArchiveHabitRequest {
    pub habit: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArchiveHabitResponse {
    pub habit: String,
    pub status: String,
}

#[derive(Debug, Deserialize)]
pub struct SetHabitRemindersRequest {
    pub habit: String,
    pub times: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetHabitRemindersResponse {
    pub habit: String,
    pub times: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct HabitRecurrenceResponse {
    pub habit: String,
    pub recurrence: Option<HabitRecurrence>,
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

/// Query for one habit's completion dates.
#[derive(Debug, Default, Deserialize)]
pub struct HabitHistoryQuery {
    /// Display name. Matching ignores ASCII case.
    pub habit: Option<String>,
    /// Inclusive `YYYY-MM-DD` start. Omitted means no start bound.
    pub from: Option<String>,
    /// Inclusive `YYYY-MM-DD` end. Omitted means no end bound.
    pub to: Option<String>,
}

/// One completion day for the history response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HabitCompletion {
    pub date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub recorded_at: String,
}

/// Completion dates for one habit, oldest date first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HabitHistory {
    pub habit: String,
    pub completions: Vec<HabitCompletion>,
}

/// Query for one habit's due days.
#[derive(Debug, Default, Deserialize)]
pub struct HabitDueQuery {
    /// Display name. Matching ignores ASCII case.
    pub habit: Option<String>,
    /// Inclusive `YYYY-MM-DD` start.
    pub from: Option<String>,
    /// Inclusive `YYYY-MM-DD` end.
    pub to: Option<String>,
}

/// Due days for one habit, oldest date first.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HabitDueDays {
    pub habit: String,
    pub from: String,
    pub to: String,
    pub due: Vec<String>,
}

/// Inclusive span of a 366-day window, including a leap day.
const MAX_DUE_SPAN_DAYS: i32 = 365;

impl LifeService {
    pub async fn list_habits(&self, reference_date: Option<&str>) -> LifeResult<Vec<HabitStatus>> {
        let today = match reference_date {
            Some(raw) => parse_ymd(raw)?,
            None => self.today_local(),
        };
        let rows = self.require_outbox()?.list_habits()?;
        rows.iter()
            .map(|row| status_from_record(row, today))
            .collect()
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
        let outcome = self.require_outbox()?.check_in_habit(
            &habit_name,
            &date.to_string(),
            note.as_deref(),
            UtcStamp::now(),
            &provenance_json(provenance)?,
        )?;
        Ok(CheckinHabitResponse {
            already_checked_in: outcome.already_checked_in,
            date: date.to_string(),
            status: status_from_record(&outcome.record, today)?,
        })
    }

    /// Soft-delete a habit. A second call leaves the row archived.
    ///
    /// An unknown name is not found. The list leaves the row out.
    pub async fn archive_habit(&self, habit: &str) -> LifeResult<ArchiveHabitResponse> {
        let habit_name = validate_single_line(habit, "habit name")?;
        let stored = self
            .require_outbox()?
            .archive_habit(&habit_name, UtcStamp::now())?;
        let Some(name) = stored else {
            return Err(LifeError::NotFound("habit not found".into()));
        };
        Ok(ArchiveHabitResponse {
            habit: name,
            status: "archived".into(),
        })
    }

    /// Replace reminder times. An empty list clears them.
    ///
    /// An unknown or archived habit is not found.
    pub async fn set_habit_reminders(
        &self,
        habit: &str,
        times: &[String],
    ) -> LifeResult<SetHabitRemindersResponse> {
        let habit_name = validate_single_line(habit, "habit name")?;
        let stored =
            self.require_outbox()?
                .set_habit_reminders(&habit_name, times, UtcStamp::now())?;
        let Some(set) = stored else {
            return Err(LifeError::NotFound("habit not found".into()));
        };
        Ok(SetHabitRemindersResponse {
            habit: set.name,
            times: set.times,
        })
    }

    /// Replace the recurrence rule. `None` clears it.
    ///
    /// An unknown or archived habit is not found. Reminder times stay as they are.
    pub async fn set_habit_recurrence(
        &self,
        habit: &str,
        rule: Option<HabitRecurrence>,
    ) -> LifeResult<HabitRecurrenceResponse> {
        let habit_name = validate_single_line(habit, "habit name")?;
        let stored = self.require_outbox()?.set_habit_recurrence(
            &habit_name,
            rule.as_ref(),
            UtcStamp::now(),
        )?;
        let Some(set) = stored else {
            return Err(LifeError::NotFound("habit not found".into()));
        };
        Ok(HabitRecurrenceResponse {
            habit: set.name,
            recurrence: set.recurrence,
        })
    }

    pub async fn habit_history(&self, query: &HabitHistoryQuery) -> LifeResult<HabitHistory> {
        let name = validate_single_line(query.habit.as_deref().unwrap_or(""), "habit name")?;
        let from = optional_bound(query.from.as_deref())?;
        let to = optional_bound(query.to.as_deref())?;
        reject_inverted_window(from.as_deref(), to.as_deref())?;
        self.require_outbox()?
            .habit_history(&name, from.as_deref(), to.as_deref())?
            .map(history_from_row)
            .ok_or_else(|| LifeError::NotFound("habit not found".into()))
    }

    /// Expand the stored recurrence rule into due days inside an inclusive window.
    ///
    /// A habit with no rule returns an empty list. An unknown or archived habit
    /// is not found. Reminder times stay as they are.
    pub async fn habit_due_days(&self, query: &HabitDueQuery) -> LifeResult<HabitDueDays> {
        let name = validate_single_line(query.habit.as_deref().unwrap_or(""), "habit name")?;
        let from = required_ymd(query.from.as_deref(), "from")?;
        let to = required_ymd(query.to.as_deref(), "to")?;
        reject_inverted_window(Some(&from), Some(&to))?;
        reject_wide_due_window(&from, &to)?;
        self.require_outbox()?
            .habit_due_days(&name, &from, &to)?
            .map(due_from_row)
            .ok_or_else(|| LifeError::NotFound("habit not found".into()))
    }
}

fn optional_bound(raw: Option<&str>) -> LifeResult<Option<String>> {
    match raw.map(str::trim).filter(|text| !text.is_empty()) {
        None => Ok(None),
        Some(text) => Ok(Some(parse_ymd(text)?.to_string())),
    }
}

fn required_ymd(raw: Option<&str>, field: &str) -> LifeResult<String> {
    let Some(text) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Err(LifeError::BadRequest(format!("{field} is required")));
    };
    Ok(parse_ymd(text)?.to_string())
}

fn reject_wide_due_window(from: &str, to: &str) -> LifeResult<()> {
    let start = parse_ymd(from)?;
    let end = parse_ymd(to)?;
    if (end - start).get_days() > MAX_DUE_SPAN_DAYS {
        return Err(LifeError::BadRequest(
            "from and to must span at most 366 days".into(),
        ));
    }
    Ok(())
}

fn due_from_row(row: liberado_outbox::HabitDueRow) -> HabitDueDays {
    HabitDueDays {
        habit: row.name,
        from: row.from,
        to: row.to,
        due: row.due,
    }
}

fn reject_inverted_window(from: Option<&str>, to: Option<&str>) -> LifeResult<()> {
    if let (Some(start), Some(end)) = (from, to)
        && start > end
    {
        return Err(LifeError::BadRequest("from must be on or before to".into()));
    }
    Ok(())
}

fn history_from_row(row: HabitHistoryRow) -> HabitHistory {
    HabitHistory {
        habit: row.name,
        completions: row
            .completions
            .into_iter()
            .map(|day| HabitCompletion {
                date: day.date,
                note: day.note,
                recorded_at: day.recorded_at,
            })
            .collect(),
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

fn status_from_record(record: &HabitRecord, today: Date) -> LifeResult<HabitStatus> {
    let mut dates = Vec::with_capacity(record.checkins.len());
    for day in &record.checkins {
        dates.push(parse_stored_date(&day.date)?);
    }
    let mut status = summarize_habit(&record.name, &dates, today);
    status.reminder_times.clone_from(&record.reminder_times);
    status.recurrence.clone_from(&record.recurrence);
    Ok(status)
}

fn parse_stored_date(raw: &str) -> LifeResult<Date> {
    raw.parse::<Date>()
        .map_err(|_| LifeError::Internal(format!("stored habit date is not YYYY-MM-DD: {raw}")))
}

fn summarize_habit(name: &str, dates: &[Date], today: Date) -> HabitStatus {
    let checked_in_today = dates.binary_search(&today).is_ok();
    let current_streak = compute_current_streak(dates, today);
    let longest_streak = compute_longest_streak(dates);
    let recent_dates: Vec<String> = dates
        .iter()
        .rev()
        .take(14)
        .map(ToString::to_string)
        .collect();
    HabitStatus {
        habit: name.to_string(),
        current_streak,
        longest_streak,
        checked_in_today,
        total_checkins: dates.len(),
        recent_dates,
        reminder_times: Vec::new(),
        recurrence: None,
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
