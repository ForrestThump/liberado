//! Expand one stored habit rule into local due days.
//!
//! The series starts on the earliest check-in. The caller supplies an inclusive
//! window. Clock times stay in `habit_reminder_times`.

use jiff::Span;
use jiff::civil::{Date, Weekday};
use rusqlite::Connection;

use crate::error::{Error, Result};
use crate::habit_record::{habit_key, stored_habit, validate_date, validate_name};
use crate::habit_recurrence::{
    HabitRecurrence, RecurrenceEnd, RecurrenceUnit, load_habit_recurrence,
};
use crate::store::Outbox;

/// Inclusive window of one year, including a leap day.
const MAX_DUE_SPAN_DAYS: i32 = 365;

/// Due days for one active habit inside an inclusive local window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitDueRow {
    pub name: String,
    pub from: String,
    pub to: String,
    pub due: Vec<String>,
}

struct Series<'a> {
    start: Date,
    from: Date,
    until: Date,
    interval: u32,
    count: Option<u32>,
    weekdays: &'a [String],
}

struct DueInput {
    name: String,
    rule: Option<HabitRecurrence>,
    start: Option<Date>,
}

impl Outbox {
    /// Due days for one active habit.
    ///
    /// `Ok(None)` means the habit is missing or archived. A habit with no rule
    /// returns an empty `due` list. `from` and `to` are inclusive `YYYY-MM-DD`
    /// dates, and the window is at most 366 days.
    pub fn habit_due_days(&self, name: &str, from: &str, to: &str) -> Result<Option<HabitDueRow>> {
        let name = validate_name(name)?;
        let from = validate_date(from)?;
        let to = validate_date(to)?;
        let from_date = parse_stored_day(&from)?;
        let to_date = parse_stored_day(&to)?;
        reject_window(from_date, to_date)?;
        let key = habit_key(&name);
        let Some(inputs) = ({
            let conn = self.lock();
            load_due_inputs(&conn, &key)?
        }) else {
            return Ok(None);
        };
        let due = due_for_input(&inputs, from_date, to_date)?;
        Ok(Some(HabitDueRow {
            name: inputs.name,
            from,
            to,
            due,
        }))
    }
}

fn due_for_input(inputs: &DueInput, from: Date, to: Date) -> Result<Vec<String>> {
    let Some(rule) = inputs.rule.as_ref() else {
        return Ok(empty_due_days());
    };
    let Some(start) = inputs.start else {
        return Ok(empty_due_days());
    };
    expand_due_days(rule, start, from, to)
}

fn empty_due_days() -> Vec<String> {
    Vec::new()
}

fn reject_window(from: Date, to: Date) -> Result<()> {
    if from > to {
        return Err(Error::Invalid("from must be on or before to".into()));
    }
    if (to - from).get_days() > MAX_DUE_SPAN_DAYS {
        return Err(Error::Invalid(
            "from and to must span at most 366 days".into(),
        ));
    }
    Ok(())
}

fn load_due_inputs(conn: &Connection, key: &str) -> Result<Option<DueInput>> {
    let Some(row) = stored_habit(conn, key)? else {
        return Ok(None);
    };
    if row.archived {
        return Ok(None);
    }
    let start = match earliest_checkin(conn, key)? {
        Some(raw) => Some(parse_stored_day(&raw)?),
        None => None,
    };
    Ok(Some(DueInput {
        name: row.name,
        rule: load_habit_recurrence(conn, key)?,
        start,
    }))
}

fn earliest_checkin(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT MIN(local_date) FROM habit_checkins WHERE habit_key = ?1",
        [key],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

fn parse_stored_day(raw: &str) -> Result<Date> {
    raw.parse::<Date>()
        .map_err(|_| Error::Invalid(format!("stored habit date is not YYYY-MM-DD: {raw}")))
}

fn expand_due_days(
    rule: &HabitRecurrence,
    start: Date,
    from: Date,
    to: Date,
) -> Result<Vec<String>> {
    if rule.interval == 0 {
        return Err(Error::Invalid("interval must be an integer >= 1".into()));
    }
    if to < start {
        return Ok(Vec::new());
    }
    let until = last_due_day(&rule.end, to)?;
    if until < start {
        return Ok(Vec::new());
    }
    let series = Series {
        start,
        from,
        until,
        interval: rule.interval,
        count: occurrence_limit(&rule.end),
        weekdays: &rule.weekdays,
    };
    Ok(match rule.unit {
        RecurrenceUnit::Day => expand_days(&series),
        RecurrenceUnit::Week => expand_weeks(&series),
        RecurrenceUnit::Month => expand_months(&series),
        RecurrenceUnit::Year => expand_years(&series),
    })
}

fn last_due_day(end: &RecurrenceEnd, to: Date) -> Result<Date> {
    match end {
        RecurrenceEnd::Never | RecurrenceEnd::After { .. } => Ok(to),
        RecurrenceEnd::On { date } => {
            let last = parse_stored_day(date)?;
            Ok(if last < to { last } else { to })
        }
    }
}

fn occurrence_limit(end: &RecurrenceEnd) -> Option<u32> {
    match end {
        RecurrenceEnd::After { count } => Some(*count),
        RecurrenceEnd::Never | RecurrenceEnd::On { .. } => None,
    }
}

fn expand_days(series: &Series<'_>) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = first_day_index(series.start, series.from, series.interval);
    let mut seen = u32::try_from(index).unwrap_or(u32::MAX);
    let interval = i64::from(series.interval);
    loop {
        if count_exhausted(seen, series.count) {
            break;
        }
        let Some(offset) = index.checked_mul(interval) else {
            break;
        };
        let Some(date) = add_days(series.start, offset) else {
            break;
        };
        if after_last_due_day(date, series.until) {
            break;
        }
        record(&mut out, date, series.from, &mut seen);
        index = index.saturating_add(1);
    }
    out
}

fn div_ceil_positive(value: i64, divisor: i64) -> i64 {
    let quotient = value / divisor;
    if value % divisor == 0 {
        quotient
    } else {
        quotient + 1
    }
}

fn first_day_index(start: Date, from: Date, interval: u32) -> i64 {
    if from <= start {
        return 0;
    }
    let days = i64::from((from - start).get_days());
    if days <= 0 {
        return 0;
    }
    div_ceil_positive(days, i64::from(interval))
}

fn expand_weeks(series: &Series<'_>) -> Vec<String> {
    let origin = sunday_on_or_before(series.start);
    let mut cursor = if series.count.is_none() && series.from > series.start {
        series.from
    } else {
        series.start
    };
    let mut out = Vec::new();
    let mut seen = 0u32;
    while cursor <= series.until {
        if is_week_due(cursor, series, origin) {
            if count_exhausted(seen, series.count) {
                break;
            }
            record(&mut out, cursor, series.from, &mut seen);
        }
        let Some(next) = add_days(cursor, 1) else {
            break;
        };
        cursor = next;
    }
    out
}

fn is_week_due(date: Date, series: &Series<'_>, origin: Date) -> bool {
    let label = weekday_label(date);
    if !series.weekdays.iter().any(|day| day.as_str() == label) {
        return false;
    }
    week_index(origin, date) % i64::from(series.interval) == 0
}

fn expand_months(series: &Series<'_>) -> Vec<String> {
    expand_calendar(series, add_months, month_has_passed)
}

fn expand_years(series: &Series<'_>) -> Vec<String> {
    expand_calendar(series, add_years, year_has_passed)
}

fn expand_calendar(
    series: &Series<'_>,
    step_to: fn(Date, i64) -> Option<Date>,
    past: fn(Date, i64, Date) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut step = 0i64;
    let mut seen = 0u32;
    loop {
        if count_exhausted(seen, series.count) {
            break;
        }
        let Some(offset) = step.checked_mul(i64::from(series.interval)) else {
            break;
        };
        match step_to(series.start, offset) {
            Some(date) => {
                if after_last_due_day(date, series.until) {
                    break;
                }
                record(&mut out, date, series.from, &mut seen);
            }
            None => {
                if past(series.start, offset, series.until) {
                    break;
                }
            }
        }
        step = step.saturating_add(1);
    }
    out
}

fn add_months(start: Date, months: i64) -> Option<Date> {
    let origin = i64::from(start.year()) * 12 + i64::from(start.month()) - 1;
    let shifted = origin.checked_add(months)?;
    date_in_month(shifted, start.day())
}

fn month_has_passed(start: Date, months: i64, until: Date) -> bool {
    let origin = i64::from(start.year()) * 12 + i64::from(start.month()) - 1;
    let Some(shifted) = origin.checked_add(months) else {
        return true;
    };
    date_in_month(shifted, 1).is_none_or(|first| first > until)
}

fn date_in_month(shifted: i64, day: i8) -> Option<Date> {
    let year = i16::try_from(shifted.div_euclid(12)).ok()?;
    let month = i8::try_from(shifted.rem_euclid(12) + 1).ok()?;
    Date::new(year, month, day).ok()
}

fn add_years(start: Date, years: i64) -> Option<Date> {
    let year = i64::from(start.year()).checked_add(years)?;
    let year = i16::try_from(year).ok()?;
    Date::new(year, start.month(), start.day()).ok()
}

fn year_has_passed(start: Date, years: i64, until: Date) -> bool {
    let Some(year) = i64::from(start.year()).checked_add(years) else {
        return true;
    };
    let Ok(year) = i16::try_from(year) else {
        return true;
    };
    Date::new(year, 1, 1).ok().is_none_or(|first| first > until)
}

/// True when `date` is after the last day that can still be due.
fn after_last_due_day(date: Date, last: Date) -> bool {
    date > last
}

fn count_exhausted(seen: u32, count: Option<u32>) -> bool {
    count.is_some_and(|max| seen >= max)
}

fn record(out: &mut Vec<String>, date: Date, from: Date, seen: &mut u32) {
    if date >= from {
        out.push(date.to_string());
    }
    *seen = seen.saturating_add(1);
}

fn add_days(date: Date, days: i64) -> Option<Date> {
    date.checked_add(Span::new().days(days)).ok()
}

fn sunday_on_or_before(date: Date) -> Date {
    let back = weekday_offset(date);
    if back == 0 {
        return date;
    }
    date.checked_sub(Span::new().days(back)).unwrap_or(date)
}

fn week_index(origin: Date, date: Date) -> i64 {
    let sunday = sunday_on_or_before(date);
    i64::from((sunday - origin).get_days()) / 7
}

fn weekday_label(date: Date) -> &'static str {
    match date.weekday() {
        Weekday::Sunday => "sunday",
        Weekday::Monday => "monday",
        Weekday::Tuesday => "tuesday",
        Weekday::Wednesday => "wednesday",
        Weekday::Thursday => "thursday",
        Weekday::Friday => "friday",
        Weekday::Saturday => "saturday",
    }
}

fn weekday_offset(date: Date) -> i64 {
    match date.weekday() {
        Weekday::Sunday => 0,
        Weekday::Monday => 1,
        Weekday::Tuesday => 2,
        Weekday::Wednesday => 3,
        Weekday::Thursday => 4,
        Weekday::Friday => 5,
        Weekday::Saturday => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::habit_recurrence::{RecurrenceEnd, RecurrenceUnit, parse_habit_recurrence};
    use liberado_common::UtcStamp;
    use serde_json::json;

    fn at() -> UtcStamp {
        UtcStamp::from_civil_utc(2026, 12, 2, 18, 0, 0).unwrap()
    }

    fn open() -> (tempfile::TempDir, Outbox) {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
        (dir, outbox)
    }

    fn day(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    fn rule(value: serde_json::Value) -> HabitRecurrence {
        parse_habit_recurrence(&value).unwrap()
    }

    fn due(rule: &HabitRecurrence, start: Date, from: Date, to: Date) -> Vec<String> {
        expand_due_days(rule, start, from, to).unwrap()
    }

    #[test]
    fn end_on_keeps_the_end_date() {
        let rule = rule(json!({
            "interval": 2,
            "unit": "day",
            "end": { "type": "on", "date": "2026-12-07" }
        }));
        let dates = due(&rule, day(2026, 12, 1), day(2026, 12, 1), day(2026, 12, 20));
        assert_eq!(
            dates,
            ["2026-12-01", "2026-12-03", "2026-12-05", "2026-12-07"]
        );
    }

    #[test]
    fn after_count_starts_at_the_series_start() {
        let rule = rule(json!({
            "interval": 1,
            "unit": "day",
            "end": { "type": "after", "count": 3 }
        }));
        let dates = due(&rule, day(2026, 12, 1), day(2026, 12, 3), day(2026, 12, 10));
        assert_eq!(dates, ["2026-12-03"]);
    }

    #[test]
    fn daily_interval_jumps_to_the_window() {
        let rule = rule(json!({
            "interval": 2,
            "unit": "day",
            "end": { "type": "never" }
        }));
        let dates = due(&rule, day(2026, 12, 1), day(2026, 12, 4), day(2026, 12, 8));
        assert_eq!(dates, ["2026-12-05", "2026-12-07"]);
    }

    #[test]
    fn weekly_interval_uses_sunday_weeks() {
        let rule = rule(json!({
            "interval": 2,
            "unit": "week",
            "weekdays": ["monday", "friday"],
            "end": { "type": "never" }
        }));
        let dates = due(&rule, day(2026, 12, 2), day(2026, 12, 1), day(2026, 12, 20));
        assert_eq!(dates, ["2026-12-04", "2026-12-14", "2026-12-18"]);
    }

    #[test]
    fn month_skips_a_missing_day_without_counting_it() {
        let rule = rule(json!({
            "interval": 1,
            "unit": "month",
            "end": { "type": "after", "count": 2 }
        }));
        let dates = due(&rule, day(2026, 1, 31), day(2026, 1, 1), day(2026, 5, 31));
        assert_eq!(dates, ["2026-01-31", "2026-03-31"]);
    }

    #[test]
    fn year_skips_a_non_leap_day() {
        let rule = rule(json!({
            "interval": 1,
            "unit": "year",
            "end": { "type": "never" }
        }));
        let dates = due(&rule, day(2024, 2, 29), day(2024, 1, 1), day(2032, 12, 31));
        assert_eq!(dates, ["2024-02-29", "2028-02-29", "2032-02-29"]);
    }

    #[test]
    fn a_window_before_the_start_is_empty() {
        let rule = rule(json!({
            "interval": 1,
            "unit": "day",
            "end": { "type": "never" }
        }));
        let dates = due(&rule, day(2026, 12, 10), day(2026, 12, 1), day(2026, 12, 5));
        assert!(dates.is_empty());
    }

    #[test]
    fn weekday_offsets_cover_the_week() {
        let sunday = day(2026, 12, 6);
        let names = [
            "sunday",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
        ];
        for offset in 0..7 {
            let date = sunday.checked_add(Span::new().days(offset)).unwrap();
            assert_eq!(weekday_offset(date), offset);
            assert_eq!(weekday_label(date), names[offset as usize]);
        }
        assert_eq!(sunday_on_or_before(day(2026, 12, 9)), sunday);
    }

    #[test]
    fn a_zero_interval_is_rejected() {
        let rule = HabitRecurrence {
            interval: 0,
            unit: RecurrenceUnit::Day,
            weekdays: Vec::new(),
            end: RecurrenceEnd::Never,
        };
        let err = expand_due_days(&rule, day(2026, 12, 1), day(2026, 12, 1), day(2026, 12, 2))
            .unwrap_err();
        assert!(err.to_string().contains("interval"));
    }

    #[test]
    fn a_habit_with_no_rule_has_no_due_days() {
        let (_dir, outbox) = open();
        outbox
            .check_in_habit("Sample", "2026-12-02", None, at(), "test")
            .unwrap();
        outbox
            .set_habit_reminders("Sample", &["07:00".into()], at())
            .unwrap();
        let row = outbox
            .habit_due_days("sample", "2026-12-01", "2026-12-20")
            .unwrap()
            .unwrap();
        assert_eq!(row.name, "Sample");
        assert!(row.due.is_empty());
        assert_eq!(outbox.list_habits().unwrap()[0].reminder_times, ["07:00"]);
        assert!(
            outbox
                .habit_due_days("Missing", "2026-12-01", "2026-12-20")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn stored_rule_uses_the_earliest_check_in_and_hides_an_archive() {
        let (_dir, outbox) = open();
        outbox
            .check_in_habit("Sample", "2026-12-10", None, at(), "test")
            .unwrap();
        outbox
            .check_in_habit("Sample", "2026-12-01", None, at(), "test")
            .unwrap();
        let recurrence = rule(json!({
            "interval": 2,
            "unit": "day",
            "end": { "type": "never" }
        }));
        outbox
            .set_habit_recurrence("Sample", Some(&recurrence), at())
            .unwrap();
        let row = outbox
            .habit_due_days("Sample", "2026-12-01", "2026-12-08")
            .unwrap()
            .unwrap();
        assert_eq!(
            row.due,
            ["2026-12-01", "2026-12-03", "2026-12-05", "2026-12-07"]
        );

        assert!(outbox.archive_habit("Sample", at()).unwrap().is_some());
        assert!(
            outbox
                .habit_due_days("Sample", "2026-12-01", "2026-12-08")
                .unwrap()
                .is_none()
        );
        outbox
            .check_in_habit("sample", "2026-12-02", None, at(), "test")
            .unwrap();
        let restored = outbox
            .habit_due_days("Sample", "2026-12-01", "2026-12-08")
            .unwrap()
            .unwrap();
        assert_eq!(restored.due[0], "2026-12-01");
    }

    #[test]
    fn a_window_past_366_days_is_rejected() {
        let (_dir, outbox) = open();
        outbox
            .check_in_habit("Sample", "2024-01-01", None, at(), "test")
            .unwrap();
        let err = outbox
            .habit_due_days("Sample", "2024-01-01", "2025-01-01")
            .unwrap_err();
        assert!(err.to_string().contains("366"));
        let year = rule(json!({
            "interval": 1,
            "unit": "day",
            "end": { "type": "never" }
        }));
        outbox
            .set_habit_recurrence("Sample", Some(&year), at())
            .unwrap();
        let row = outbox
            .habit_due_days("Sample", "2024-01-01", "2024-12-31")
            .unwrap()
            .unwrap();
        assert_eq!(row.due.len(), 366);
        assert_eq!(row.due[0], "2024-01-01");
        assert_eq!(row.due[365], "2024-12-31");
    }
}
