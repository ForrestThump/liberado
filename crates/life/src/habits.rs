//! Habits domain. The rows in `liberado.db` are the record.
//!
//! List, check-in, and streak read and write that file. The habits note stays
//! where it is. This module does not read it and does not import it.
//!
//! A current streak is a run of consecutive days ending on the reference day,
//! or on the day before when that day is checked in and the reference day is not.

use jiff::Span;
use jiff::civil::Date;
use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::HabitRecord;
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
    Ok(summarize_habit(&record.name, &dates, today))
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
