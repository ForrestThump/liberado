//! Custom frequency for one habit.
//!
//! The rule is the Proton Calendar custom frequency: an interval, a unit, weekdays
//! only when the unit is week, and an end. Clock times stay in `habit_reminder_times`.
//! Due days are expanded in `habit_due`. This module does not send reminders.

use jiff::civil::Date;
use liberado_common::UtcStamp;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::habit_record::{habit_key, stored_habit, touch_habit, validate_name};
use crate::store::Outbox;

type Parse<T> = std::result::Result<T, String>;

const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

/// How far apart occurrences sit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecurrenceUnit {
    Day,
    Week,
    Month,
    Year,
}

/// When the series stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RecurrenceEnd {
    Never,
    On { date: String },
    After { count: u32 },
}

/// One custom frequency. Weekdays are Sunday-first and lowercase.
///
/// `weekdays` is empty unless `unit` is [`RecurrenceUnit::Week`]. Serialization
/// omits an empty list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HabitRecurrence {
    pub interval: u32,
    pub unit: RecurrenceUnit,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weekdays: Vec<String>,
    pub end: RecurrenceEnd,
}

/// Stored rule after a replace or a clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitRecurrenceSet {
    pub name: String,
    pub recurrence: Option<HabitRecurrence>,
}

enum EndKind {
    Never,
    On,
    After,
}

struct StoredRecurrence {
    interval: i64,
    unit: String,
    end_kind: String,
    end_date: Option<String>,
    end_count: Option<i64>,
}

impl Outbox {
    /// Replace or clear the recurrence rule for an active habit.
    ///
    /// `None` clears the rule. `Ok(None)` means the habit is missing or archived.
    /// An invalid rule returns [`Error::Invalid`] and leaves the stored rule as it is.
    pub fn set_habit_recurrence(
        &self,
        name: &str,
        rule: Option<&HabitRecurrence>,
        at: UtcStamp,
    ) -> Result<Option<HabitRecurrenceSet>> {
        let name = validate_name(name)?;
        let rule = match rule {
            Some(rule) => Some(canonical_rule(rule)?),
            None => None,
        };
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let key = habit_key(&name);
        let Some(row) = stored_habit(&tx, &key)? else {
            return Ok(None);
        };
        if row.archived {
            return Ok(None);
        }
        write_or_clear(&tx, &key, rule.as_ref())?;
        touch_habit(&tx, &key, at)?;
        tx.commit()?;
        Ok(Some(HabitRecurrenceSet {
            name: row.name,
            recurrence: rule,
        }))
    }
}

/// Read a rule object. Invalid combinations return [`Error::Invalid`].
pub fn parse_habit_recurrence(value: &Value) -> Result<HabitRecurrence> {
    let obj = as_object(value, "recurrence").map_err(invalid)?;
    reject_unknown(obj, &["interval", "unit", "weekdays", "end"], "recurrence").map_err(invalid)?;
    let interval =
        parse_positive(required(obj, "interval").map_err(invalid)?, "interval").map_err(invalid)?;
    let unit = parse_unit(required(obj, "unit").map_err(invalid)?).map_err(invalid)?;
    let weekdays = parse_weekdays(obj.get("weekdays"), unit).map_err(invalid)?;
    let end = parse_end(required(obj, "end").map_err(invalid)?).map_err(invalid)?;
    Ok(HabitRecurrence {
        interval,
        unit,
        weekdays,
        end,
    })
}

pub(crate) fn load_habit_recurrence(
    conn: &Connection,
    key: &str,
) -> Result<Option<HabitRecurrence>> {
    let Some(row) = read_recurrence_row(conn, key)? else {
        return Ok(None);
    };
    let weekdays = read_weekdays(conn, key)?;
    rule_from_stored(row, weekdays).map(Some)
}

fn canonical_rule(rule: &HabitRecurrence) -> Result<HabitRecurrence> {
    let value = serde_json::to_value(rule).map_err(|err| Error::Invalid(err.to_string()))?;
    parse_habit_recurrence(&value)
}

fn write_or_clear(conn: &Connection, key: &str, rule: Option<&HabitRecurrence>) -> Result<()> {
    delete_recurrence(conn, key)?;
    if let Some(rule) = rule {
        insert_recurrence(conn, key, rule)?;
    }
    Ok(())
}

fn delete_recurrence(conn: &Connection, key: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM habit_recurrence_weekdays WHERE habit_key = ?1",
        [key],
    )?;
    conn.execute("DELETE FROM habit_recurrence WHERE habit_key = ?1", [key])?;
    Ok(())
}

fn insert_recurrence(conn: &Connection, key: &str, rule: &HabitRecurrence) -> Result<()> {
    let (kind, date, count) = end_columns(&rule.end);
    conn.execute(
        "INSERT INTO habit_recurrence(habit_key, interval, unit, end_kind, end_date, end_count)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            key,
            i64::from(rule.interval),
            unit_label(rule.unit),
            kind,
            date,
            count
        ],
    )?;
    for (position, day) in rule.weekdays.iter().enumerate() {
        conn.execute(
            "INSERT INTO habit_recurrence_weekdays(habit_key, position, weekday)
             VALUES (?1, ?2, ?3)",
            params![key, position as i64, day],
        )?;
    }
    Ok(())
}

fn end_columns(end: &RecurrenceEnd) -> (&'static str, Option<&str>, Option<i64>) {
    match end {
        RecurrenceEnd::Never => ("never", None, None),
        RecurrenceEnd::On { date } => ("on", Some(date.as_str()), None),
        RecurrenceEnd::After { count } => ("after", None, Some(i64::from(*count))),
    }
}

fn unit_label(unit: RecurrenceUnit) -> &'static str {
    match unit {
        RecurrenceUnit::Day => "day",
        RecurrenceUnit::Week => "week",
        RecurrenceUnit::Month => "month",
        RecurrenceUnit::Year => "year",
    }
}

fn read_recurrence_row(conn: &Connection, key: &str) -> Result<Option<StoredRecurrence>> {
    conn.query_row(
        "SELECT interval, unit, end_kind, end_date, end_count
         FROM habit_recurrence WHERE habit_key = ?1",
        [key],
        |row| {
            Ok(StoredRecurrence {
                interval: row.get(0)?,
                unit: row.get(1)?,
                end_kind: row.get(2)?,
                end_date: row.get(3)?,
                end_count: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn read_weekdays(conn: &Connection, key: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT weekday FROM habit_recurrence_weekdays
         WHERE habit_key = ?1 ORDER BY position",
    )?;
    let rows = stmt.query_map([key], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn rule_from_stored(row: StoredRecurrence, weekdays: Vec<String>) -> Result<HabitRecurrence> {
    let rule = HabitRecurrence {
        interval: interval_from_stored(row.interval)?,
        unit: unit_from_stored(&row.unit)?,
        weekdays,
        end: end_from_stored(&row)?,
    };
    canonical_rule(&rule)
}

fn interval_from_stored(value: i64) -> Result<u32> {
    if value < 1 || value > i64::from(u32::MAX) {
        return Err(invalid(
            "stored habit recurrence interval is invalid".into(),
        ));
    }
    Ok(value as u32)
}

fn unit_from_stored(raw: &str) -> Result<RecurrenceUnit> {
    parse_unit(&Value::String(raw.to_string())).map_err(invalid)
}

fn end_from_stored(row: &StoredRecurrence) -> Result<RecurrenceEnd> {
    match row.end_kind.as_str() {
        "never" => end_never_stored(row),
        "on" => end_on_stored(row),
        "after" => end_after_stored(row),
        _ => Err(invalid("stored habit recurrence end is invalid".into())),
    }
}

fn end_never_stored(row: &StoredRecurrence) -> Result<RecurrenceEnd> {
    if row.end_date.is_some() || row.end_count.is_some() {
        return Err(invalid("stored habit recurrence end is invalid".into()));
    }
    Ok(RecurrenceEnd::Never)
}

fn end_on_stored(row: &StoredRecurrence) -> Result<RecurrenceEnd> {
    if row.end_count.is_some() {
        return Err(invalid("stored habit recurrence end is invalid".into()));
    }
    let Some(date) = row.end_date.clone() else {
        return Err(invalid("stored habit recurrence end is invalid".into()));
    };
    Ok(RecurrenceEnd::On { date })
}

fn end_after_stored(row: &StoredRecurrence) -> Result<RecurrenceEnd> {
    if row.end_date.is_some() {
        return Err(invalid("stored habit recurrence end is invalid".into()));
    }
    let Some(count) = row.end_count else {
        return Err(invalid("stored habit recurrence end is invalid".into()));
    };
    if count < 1 || count > i64::from(u32::MAX) {
        return Err(invalid("stored habit recurrence end is invalid".into()));
    }
    Ok(RecurrenceEnd::After {
        count: count as u32,
    })
}

fn invalid(message: String) -> Error {
    Error::Invalid(message)
}

fn as_object<'a>(value: &'a Value, what: &str) -> Parse<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} must be an object"))
}

fn reject_unknown(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Parse<()> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{what} has unknown field '{key}'"));
        }
    }
    Ok(())
}

fn required<'a>(obj: &'a Map<String, Value>, field: &str) -> Parse<&'a Value> {
    obj.get(field).ok_or_else(|| format!("{field} is required"))
}

fn required_str<'a>(obj: &'a Map<String, Value>, field: &str) -> Parse<&'a str> {
    match obj.get(field) {
        Some(Value::String(text)) => Ok(text),
        Some(_) => Err(format!("{field} must be a string")),
        None => Err(format!("{field} is required")),
    }
}

fn parse_positive(value: &Value, field: &str) -> Parse<u32> {
    let Some(number) = value.as_u64() else {
        return Err(format!("{field} must be an integer >= 1"));
    };
    if number < 1 || number > u64::from(u32::MAX) {
        return Err(format!("{field} must be an integer >= 1"));
    }
    Ok(number as u32)
}

fn parse_unit(value: &Value) -> Parse<RecurrenceUnit> {
    let Some(raw) = value.as_str() else {
        return Err("unit must be day, week, month, or year".into());
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "day" => Ok(RecurrenceUnit::Day),
        "week" => Ok(RecurrenceUnit::Week),
        "month" => Ok(RecurrenceUnit::Month),
        "year" => Ok(RecurrenceUnit::Year),
        _ => Err(format!(
            "unit must be day, week, month, or year, not '{raw}'"
        )),
    }
}

fn parse_weekdays(value: Option<&Value>, unit: RecurrenceUnit) -> Parse<Vec<String>> {
    if unit == RecurrenceUnit::Week {
        return weekdays_for_week(value);
    }
    if value.is_some() {
        return Err("weekdays are only allowed when unit is week".into());
    }
    Ok(Vec::new())
}

fn weekdays_for_week(value: Option<&Value>) -> Parse<Vec<String>> {
    let Some(value) = value else {
        return Err("weekdays are required when unit is week".into());
    };
    parse_weekday_list(value)
}

fn parse_weekday_list(value: &Value) -> Parse<Vec<String>> {
    let Some(items) = value.as_array() else {
        return Err("weekdays must be an array of day names".into());
    };
    if items.is_empty() {
        return Err("weekdays must name at least one day when unit is week".into());
    }
    let mut seen = [false; 7];
    for item in items {
        mark_weekday(&mut seen, item)?;
    }
    Ok(ordered_weekdays(seen))
}

fn mark_weekday(seen: &mut [bool; 7], item: &Value) -> Parse<()> {
    let Some(name) = item.as_str() else {
        return Err("weekdays must be day names".into());
    };
    let Some(index) = weekday_index(name) else {
        return Err(format!("unknown weekday '{name}'"));
    };
    if seen[index] {
        return Err("weekdays must not repeat".into());
    }
    seen[index] = true;
    Ok(())
}

fn weekday_index(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    WEEKDAYS
        .iter()
        .position(|day| day.eq_ignore_ascii_case(trimmed))
}

fn ordered_weekdays(seen: [bool; 7]) -> Vec<String> {
    let mut days = Vec::new();
    for (index, name) in WEEKDAYS.iter().enumerate() {
        if seen[index] {
            days.push((*name).to_string());
        }
    }
    days
}

fn parse_end(value: &Value) -> Parse<RecurrenceEnd> {
    let obj = as_object(value, "end")?;
    reject_unknown(obj, &["type", "date", "count"], "end")?;
    match end_kind(required_str(obj, "type")?)? {
        EndKind::Never => end_never(obj),
        EndKind::On => end_on(obj),
        EndKind::After => end_after(obj),
    }
}

fn end_kind(raw: &str) -> Parse<EndKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "never" => Ok(EndKind::Never),
        "on" => Ok(EndKind::On),
        "after" => Ok(EndKind::After),
        _ => Err("end type must be never, on, or after".into()),
    }
}

fn end_never(obj: &Map<String, Value>) -> Parse<RecurrenceEnd> {
    if obj.contains_key("date") || obj.contains_key("count") {
        return Err("end never does not take a date or a count".into());
    }
    Ok(RecurrenceEnd::Never)
}

fn end_on(obj: &Map<String, Value>) -> Parse<RecurrenceEnd> {
    if obj.contains_key("count") {
        return Err("end on does not take a count".into());
    }
    let Some(raw) = obj.get("date").and_then(Value::as_str) else {
        return Err("end on requires a local date".into());
    };
    Ok(RecurrenceEnd::On {
        date: canonical_date(raw)?,
    })
}

fn end_after(obj: &Map<String, Value>) -> Parse<RecurrenceEnd> {
    if obj.contains_key("date") {
        return Err("end after does not take a date".into());
    }
    let Some(count) = obj.get("count") else {
        return Err("end after requires a count".into());
    };
    Ok(RecurrenceEnd::After {
        count: parse_positive(count, "count")?,
    })
}

fn canonical_date(raw: &str) -> Parse<String> {
    let text = raw.trim();
    let date = text
        .parse::<Date>()
        .map_err(|_| format!("end date must be a local YYYY-MM-DD date: '{raw}'"))?;
    let canonical = date.to_string();
    if canonical != text {
        return Err(format!("end date must be a local YYYY-MM-DD date: '{raw}'"));
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at() -> UtcStamp {
        UtcStamp::from_civil_utc(2026, 12, 2, 18, 0, 0).unwrap()
    }

    fn open() -> (tempfile::TempDir, Outbox) {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
        (dir, outbox)
    }

    fn sample(outbox: &Outbox) {
        outbox
            .check_in_habit("Sample", "2026-12-01", None, at(), "test")
            .unwrap();
    }

    fn week_rule() -> Value {
        json!({
            "interval": 2,
            "unit": "week",
            "weekdays": ["friday", "Monday", "sunday"],
            "end": { "type": "never" }
        })
    }

    #[test]
    fn parse_accepts_each_unit_and_canonicalizes_weekdays() {
        let week = parse_habit_recurrence(&week_rule()).unwrap();
        assert_eq!(week.interval, 2);
        assert_eq!(week.unit, RecurrenceUnit::Week);
        assert_eq!(week.weekdays, ["sunday", "monday", "friday"]);
        assert_eq!(week.end, RecurrenceEnd::Never);
        assert_eq!(
            serde_json::to_value(&week).unwrap(),
            json!({
                "interval": 2,
                "unit": "week",
                "weekdays": ["sunday", "monday", "friday"],
                "end": { "type": "never" }
            })
        );

        let day = parse_habit_recurrence(&json!({
            "interval": 1,
            "unit": "DAY",
            "end": { "type": "ON", "date": " 2026-12-31 " }
        }))
        .unwrap();
        assert_eq!(day.unit, RecurrenceUnit::Day);
        assert!(day.weekdays.is_empty());
        assert_eq!(
            day.end,
            RecurrenceEnd::On {
                date: "2026-12-31".into()
            }
        );
        let day_json = serde_json::to_value(&day).unwrap();
        assert!(day_json.get("weekdays").is_none());

        let year = parse_habit_recurrence(&json!({
            "interval": 3,
            "unit": "year",
            "end": { "type": "after", "count": 10 }
        }))
        .unwrap();
        assert_eq!(year.unit, RecurrenceUnit::Year);
        assert_eq!(year.end, RecurrenceEnd::After { count: 10 });

        let month = parse_habit_recurrence(&json!({
            "interval": 1,
            "unit": "month",
            "end": { "type": "Never" }
        }))
        .unwrap();
        assert_eq!(month.unit, RecurrenceUnit::Month);
    }

    #[test]
    fn parse_rejects_invalid_combinations() {
        for (value, needle) in invalid_rules() {
            let err = parse_habit_recurrence(&value).unwrap_err();
            let message = err.to_string();
            assert!(
                message.contains(needle),
                "{value} -> {message}, want {needle}"
            );
        }
    }

    fn invalid_rules() -> Vec<(Value, &'static str)> {
        vec![
            (json!("nope"), "must be an object"),
            (
                json!({ "unit": "day", "end": { "type": "never" } }),
                "interval",
            ),
            (
                json!({ "interval": 0, "unit": "day", "end": { "type": "never" } }),
                "interval",
            ),
            (
                json!({ "interval": -1, "unit": "day", "end": { "type": "never" } }),
                "interval",
            ),
            (
                json!({ "interval": 1.5, "unit": "day", "end": { "type": "never" } }),
                "interval",
            ),
            (
                json!({ "interval": "1", "unit": "day", "end": { "type": "never" } }),
                "interval",
            ),
            (json!({ "interval": 1, "end": { "type": "never" } }), "unit"),
            (
                json!({ "interval": 1, "unit": "hour", "end": { "type": "never" } }),
                "unit",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "weekdays": ["monday"],
                    "end": { "type": "never" }
                }),
                "only allowed",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "week",
                    "weekdays": [],
                    "end": { "type": "never" }
                }),
                "at least one",
            ),
            (
                json!({ "interval": 1, "unit": "week", "end": { "type": "never" } }),
                "required",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "week",
                    "weekdays": ["funday"],
                    "end": { "type": "never" }
                }),
                "unknown weekday",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "week",
                    "weekdays": ["monday", "Monday"],
                    "end": { "type": "never" }
                }),
                "must not repeat",
            ),
            (json!({ "interval": 1, "unit": "day" }), "end"),
            (
                json!({ "interval": 1, "unit": "day", "end": "never" }),
                "must be an object",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "end": { "type": "never", "date": "2026-12-31" }
                }),
                "does not take a date",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "end": { "type": "on", "count": 2 }
                }),
                "does not take a count",
            ),
            (
                json!({ "interval": 1, "unit": "day", "end": { "type": "on" } }),
                "requires a local date",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "end": { "type": "on", "date": "2026-02-31" }
                }),
                "YYYY-MM-DD",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "end": { "type": "on", "date": "2026-12-31T00:00:00" }
                }),
                "YYYY-MM-DD",
            ),
            (
                json!({ "interval": 1, "unit": "day", "end": { "type": "after" } }),
                "requires a count",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "end": { "type": "after", "count": 0 }
                }),
                "count",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "end": { "type": "after", "date": "2026-12-31" }
                }),
                "does not take a date",
            ),
            (
                json!({ "interval": 1, "unit": "day", "end": { "type": "until" } }),
                "end type",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "day",
                    "times": ["07:00"],
                    "end": { "type": "never" }
                }),
                "unknown field 'times'",
            ),
            (
                json!({
                    "interval": 1,
                    "unit": "week",
                    "weekdays": "monday",
                    "end": { "type": "never" }
                }),
                "must be an array",
            ),
        ]
    }

    #[test]
    fn set_replaces_the_whole_rule_and_keeps_reminder_times() {
        let (_dir, outbox) = open();
        sample(&outbox);
        outbox
            .set_habit_reminders("Sample", &["07:00".into(), "22:00".into()], at())
            .unwrap();
        let first = outbox
            .set_habit_recurrence(
                "sample",
                Some(&parse_habit_recurrence(&week_rule()).unwrap()),
                at(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(first.name, "Sample");
        assert_eq!(
            first.recurrence.as_ref().unwrap().weekdays,
            ["sunday", "monday", "friday"]
        );

        let listed = outbox.list_habits().unwrap();
        assert_eq!(listed[0].reminder_times, ["07:00", "22:00"]);
        assert_eq!(
            listed[0].recurrence.as_ref().unwrap().weekdays,
            ["sunday", "monday", "friday"]
        );

        let day = parse_habit_recurrence(&json!({
            "interval": 1,
            "unit": "day",
            "end": { "type": "on", "date": "2026-12-31" }
        }))
        .unwrap();
        outbox
            .set_habit_recurrence("Sample", Some(&day), at())
            .unwrap();
        let replaced = &outbox.list_habits().unwrap()[0];
        assert_eq!(
            replaced.recurrence.as_ref().unwrap().unit,
            RecurrenceUnit::Day
        );
        assert!(replaced.recurrence.as_ref().unwrap().weekdays.is_empty());
        assert_eq!(replaced.reminder_times, ["07:00", "22:00"]);

        let bogus = HabitRecurrence {
            interval: 0,
            unit: RecurrenceUnit::Day,
            weekdays: Vec::new(),
            end: RecurrenceEnd::Never,
        };
        assert!(
            outbox
                .set_habit_recurrence("Sample", Some(&bogus), at())
                .is_err()
        );
        assert_eq!(
            outbox.list_habits().unwrap()[0]
                .recurrence
                .as_ref()
                .unwrap()
                .unit,
            RecurrenceUnit::Day
        );

        let cleared = outbox
            .set_habit_recurrence("Sample", None, at())
            .unwrap()
            .unwrap();
        assert!(cleared.recurrence.is_none());
        let after = &outbox.list_habits().unwrap()[0];
        assert!(after.recurrence.is_none());
        assert_eq!(after.reminder_times, ["07:00", "22:00"]);
        assert!(
            outbox
                .set_habit_recurrence("Missing", None, at())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn archived_habit_rejects_a_rule_and_check_in_keeps_it() {
        let (_dir, outbox) = open();
        sample(&outbox);
        let rule = parse_habit_recurrence(&json!({
            "interval": 1,
            "unit": "day",
            "end": { "type": "after", "count": 4 }
        }))
        .unwrap();
        outbox
            .set_habit_recurrence("Sample", Some(&rule), at())
            .unwrap();
        assert!(outbox.archive_habit("Sample", at()).unwrap().is_some());
        assert!(
            outbox
                .set_habit_recurrence("Sample", Some(&rule), at())
                .unwrap()
                .is_none()
        );
        assert!(outbox.list_habits().unwrap().is_empty());

        let restored = outbox
            .check_in_habit("sample", "2026-12-02", None, at(), "test")
            .unwrap();
        assert_eq!(
            restored.record.recurrence.as_ref().unwrap().end,
            RecurrenceEnd::After { count: 4 }
        );
        assert_eq!(
            outbox.list_habits().unwrap()[0]
                .recurrence
                .as_ref()
                .unwrap()
                .end,
            RecurrenceEnd::After { count: 4 }
        );
    }
}
