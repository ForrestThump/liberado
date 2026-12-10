//! Habit rows and check-ins in `liberado.db`.
//!
//! The row is the habit. `habit_checkins` stores one local date per habit.
//! A streak is derived from those dates. This module does not read a note
//! and does not import one.

use jiff::civil::Date;
use liberado_common::UtcStamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};
use crate::habit_recurrence::{HabitRecurrence, load_habit_recurrence};
use crate::store::Outbox;
use crate::time::stamp;

/// One stored check-in day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitCheckin {
    pub date: String,
    pub note: Option<String>,
}

/// One habit and its check-in days, oldest date first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitRecord {
    pub name: String,
    pub checkins: Vec<HabitCheckin>,
    /// Local `HH:MM` reminder times, in the order last written.
    pub reminder_times: Vec<String>,
    /// Custom frequency. `None` means the habit has no recurrence rule.
    pub recurrence: Option<HabitRecurrence>,
}

/// Stored reminder times after a replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitReminderSet {
    pub name: String,
    pub times: Vec<String>,
}

/// One active habit reminder. Archived habits are left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitReminderSlot {
    pub name: String,
    pub name_key: String,
    pub local_time: String,
}

pub(crate) struct StoredHabit {
    pub(crate) name: String,
    pub(crate) archived: bool,
}

/// Result of writing one check-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitCheckinOutcome {
    pub already_checked_in: bool,
    pub record: HabitRecord,
}

/// One stored completion day, including the time the row was first written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitCompletionRow {
    pub date: String,
    pub note: Option<String>,
    pub recorded_at: String,
}

/// One habit and the completion days in an inclusive local-date window.
///
/// `completions` is oldest date first. An empty window is an empty list.
/// The habit name is the stored spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitHistoryRow {
    pub name: String,
    pub completions: Vec<HabitCompletionRow>,
}

impl Outbox {
    /// Insert a check-in for `name` on `date`.
    ///
    /// The first call creates the habit. A later call for an archived habit
    /// clears the archive and keeps that row. The same name in any ASCII case
    /// is the same habit, and the stored spelling is the first one. The same
    /// date and the same note writes nothing. A different note on that date
    /// replaces the note and still reports an existing check-in.
    pub fn check_in_habit(
        &self,
        name: &str,
        date: &str,
        note: Option<&str>,
        at: UtcStamp,
        provenance: &str,
    ) -> Result<HabitCheckinOutcome> {
        let name = validate_name(name)?;
        let date = validate_date(date)?;
        let note = validate_note(note)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let key = ensure_habit(&tx, &name, at)?;
        let already = write_checkin(&tx, &key, &date, note.as_deref(), at, provenance)?;
        let record = load_habit(&tx, &key)?;
        tx.commit()?;
        Ok(HabitCheckinOutcome {
            already_checked_in: already,
            record,
        })
    }

    /// Every active habit, by display name, with check-in days oldest first.
    ///
    /// Archived rows stay in the database and are left out of this list.
    pub fn list_habits(&self) -> Result<Vec<HabitRecord>> {
        let conn = self.lock();
        let mut rows = list_on(&conn)?;
        for row in &mut rows {
            let key = habit_key(&row.name);
            row.reminder_times = reminder_times(&conn, &key)?;
            row.recurrence = load_habit_recurrence(&conn, &key)?;
        }
        Ok(rows)
    }

    /// Soft-delete a habit. A second call leaves the row as it is.
    ///
    /// `Ok(None)` means no habit has that name. `Ok(Some(name))` is the stored
    /// spelling, whether this call archived it or it was already archived.
    pub fn archive_habit(&self, name: &str, at: UtcStamp) -> Result<Option<String>> {
        let name = validate_name(name)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let Some(row) = stored_habit(&tx, &habit_key(&name))? else {
            return Ok(None);
        };
        if !row.archived {
            mark_archived(&tx, &habit_key(&name), at)?;
        }
        tx.commit()?;
        Ok(Some(row.name))
    }

    /// Replace the reminder times for an active habit.
    ///
    /// An empty list clears reminders. `Ok(None)` means the habit is missing
    /// or archived. Invalid clocks and duplicates return [`Error::Invalid`].
    pub fn set_habit_reminders(
        &self,
        name: &str,
        times: &[String],
        at: UtcStamp,
    ) -> Result<Option<HabitReminderSet>> {
        let name = validate_name(name)?;
        let times = normalize_times(times)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let key = habit_key(&name);
        let Some(row) = stored_habit(&tx, &key)? else {
            return Ok(None);
        };
        if row.archived {
            return Ok(None);
        }
        replace_times(&tx, &key, &times)?;
        touch_habit(&tx, &key, at)?;
        tx.commit()?;
        Ok(Some(HabitReminderSet {
            name: row.name,
            times,
        }))
    }

    /// Reminder clocks for habits that are still active.
    pub fn list_habit_reminder_slots(&self) -> Result<Vec<HabitReminderSlot>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT h.name, h.name_key, t.local_time
             FROM habits h
             INNER JOIN habit_reminder_times t ON t.habit_key = h.name_key
             WHERE h.archived_at IS NULL
             ORDER BY h.name_key, t.position",
        )?;
        let rows = stmt.query_map([], read_slot)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Completion days for one habit.
    ///
    /// The name match is ASCII case-insensitive. `Ok(None)` means no active habit
    /// has that name. An archived habit is omitted.
    /// `from` and `to` are inclusive `YYYY-MM-DD` bounds. Either bound may be
    /// omitted. A window with no days returns the habit and an empty list.
    pub fn habit_history(
        &self,
        name: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Option<HabitHistoryRow>> {
        let name = validate_name(name)?;
        let from = optional_date(from)?;
        let to = optional_date(to)?;
        if let (Some(start), Some(end)) = (&from, &to)
            && start > end
        {
            return Err(Error::Invalid("from must be on or before to".into()));
        }
        let key = habit_key(&name);
        let conn = self.lock();
        let Some(stored) = stored_name(&conn, &key)? else {
            return Ok(None);
        };
        let completions = completions_between(&conn, &key, from.as_deref(), to.as_deref())?;
        Ok(Some(HabitHistoryRow {
            name: stored,
            completions,
        }))
    }
}

pub(crate) fn validate_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() || name.contains('\n') || name.contains('\r') {
        return Err(Error::Invalid(
            "habit name must be one non-empty line".into(),
        ));
    }
    Ok(name.to_string())
}

fn optional_date(raw: Option<&str>) -> Result<Option<String>> {
    raw.map(validate_date).transpose()
}

pub(crate) fn validate_date(raw: &str) -> Result<String> {
    let text = raw.trim();
    let date = text
        .parse::<Date>()
        .map_err(|_| Error::Invalid(format!("habit date must be YYYY-MM-DD: '{raw}'")))?;
    Ok(date.to_string())
}

fn validate_note(raw: Option<&str>) -> Result<Option<String>> {
    let Some(text) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if text.contains('\n') || text.contains('\r') {
        return Err(Error::Invalid("habit note must be a single line".into()));
    }
    Ok(Some(text.to_string()))
}

pub(crate) fn habit_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn ensure_habit(conn: &Connection, name: &str, at: UtcStamp) -> Result<String> {
    let key = habit_key(name);
    if let Some(row) = stored_habit(conn, &key)? {
        if row.archived {
            clear_archive(conn, &key, at)?;
        }
        return Ok(key);
    }
    let when = stamp(at);
    conn.execute(
        "INSERT INTO habits(name_key, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![key, name, when],
    )?;
    Ok(key)
}

pub(crate) fn stored_habit(conn: &Connection, key: &str) -> Result<Option<StoredHabit>> {
    conn.query_row(
        "SELECT name, archived_at FROM habits WHERE name_key = ?1",
        [key],
        |row| {
            let archived: Option<String> = row.get(1)?;
            Ok(StoredHabit {
                name: row.get(0)?,
                archived: archived.is_some(),
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

fn clear_archive(conn: &Connection, key: &str, at: UtcStamp) -> Result<()> {
    let when = stamp(at);
    conn.execute(
        "UPDATE habits SET archived_at = NULL, updated_at = ?2 WHERE name_key = ?1",
        params![key, when],
    )?;
    Ok(())
}

fn mark_archived(conn: &Connection, key: &str, at: UtcStamp) -> Result<()> {
    let when = stamp(at);
    conn.execute(
        "UPDATE habits SET archived_at = ?2, updated_at = ?2
         WHERE name_key = ?1 AND archived_at IS NULL",
        params![key, when],
    )?;
    Ok(())
}

fn normalize_times(raw: &[String]) -> Result<Vec<String>> {
    let mut times = Vec::with_capacity(raw.len());
    for item in raw {
        let time = validate_clock(item)?;
        if times.iter().any(|kept| kept == &time) {
            return Err(Error::Invalid("reminder times must not repeat".into()));
        }
        times.push(time);
    }
    Ok(times)
}

fn validate_clock(raw: &str) -> Result<String> {
    let text = raw.trim();
    let Some((hour, minute)) = text.split_once(':') else {
        return Err(invalid_clock());
    };
    if !clock_part(hour, 23) || !clock_part(minute, 59) {
        return Err(invalid_clock());
    }
    Ok(format!("{hour}:{minute}"))
}

fn clock_part(text: &str, max: u8) -> bool {
    let Ok(value) = text.parse::<u8>() else {
        return false;
    };
    text.len() == 2 && value <= max
}

fn invalid_clock() -> Error {
    Error::Invalid("reminder time must be HH:MM".into())
}

fn replace_times(conn: &Connection, key: &str, times: &[String]) -> Result<()> {
    conn.execute(
        "DELETE FROM habit_reminder_times WHERE habit_key = ?1",
        [key],
    )?;
    for (position, time) in times.iter().enumerate() {
        conn.execute(
            "INSERT INTO habit_reminder_times(habit_key, position, local_time)
             VALUES (?1, ?2, ?3)",
            params![key, position as i64, time],
        )?;
    }
    Ok(())
}

fn reminder_times(conn: &Connection, key: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT local_time FROM habit_reminder_times
         WHERE habit_key = ?1 ORDER BY position",
    )?;
    let rows = stmt.query_map([key], |row| row.get(0))?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn read_slot(row: &rusqlite::Row<'_>) -> rusqlite::Result<HabitReminderSlot> {
    Ok(HabitReminderSlot {
        name: row.get(0)?,
        name_key: row.get(1)?,
        local_time: row.get(2)?,
    })
}

fn write_checkin(
    conn: &Connection,
    key: &str,
    date: &str,
    note: Option<&str>,
    at: UtcStamp,
    provenance: &str,
) -> Result<bool> {
    match existing_note(conn, key, date)? {
        Some(stored) if stored.as_deref() == note => Ok(true),
        Some(_) => {
            replace_note(conn, key, date, note, provenance)?;
            touch_habit(conn, key, at)?;
            Ok(true)
        }
        None => {
            insert_checkin(conn, key, date, note, at, provenance)?;
            touch_habit(conn, key, at)?;
            Ok(false)
        }
    }
}

fn existing_note(conn: &Connection, key: &str, date: &str) -> Result<Option<Option<String>>> {
    conn.query_row(
        "SELECT note FROM habit_checkins WHERE habit_key = ?1 AND local_date = ?2",
        params![key, date],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

fn replace_note(
    conn: &Connection,
    key: &str,
    date: &str,
    note: Option<&str>,
    provenance: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE habit_checkins SET note = ?3, provenance = ?4
         WHERE habit_key = ?1 AND local_date = ?2",
        params![key, date, note, provenance],
    )?;
    Ok(())
}

fn insert_checkin(
    conn: &Connection,
    key: &str,
    date: &str,
    note: Option<&str>,
    at: UtcStamp,
    provenance: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO habit_checkins(habit_key, local_date, note, provenance, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![key, date, note, provenance, stamp(at)],
    )?;
    Ok(())
}

pub(crate) fn touch_habit(conn: &Connection, key: &str, at: UtcStamp) -> Result<()> {
    conn.execute(
        "UPDATE habits SET updated_at = ?2 WHERE name_key = ?1",
        params![key, stamp(at)],
    )?;
    Ok(())
}

fn load_habit(conn: &Connection, key: &str) -> Result<HabitRecord> {
    let name: String = conn.query_row(
        "SELECT name FROM habits WHERE name_key = ?1",
        [key],
        |row| row.get(0),
    )?;
    Ok(HabitRecord {
        name,
        checkins: checkins_for(conn, key)?,
        reminder_times: reminder_times(conn, key)?,
        recurrence: load_habit_recurrence(conn, key)?,
    })
}

fn checkins_for(conn: &Connection, key: &str) -> Result<Vec<HabitCheckin>> {
    let mut stmt = conn.prepare(
        "SELECT local_date, note FROM habit_checkins
         WHERE habit_key = ?1 ORDER BY local_date",
    )?;
    let rows = stmt.query_map([key], read_checkin)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn read_checkin(row: &rusqlite::Row<'_>) -> rusqlite::Result<HabitCheckin> {
    Ok(HabitCheckin {
        date: row.get(0)?,
        note: row.get(1)?,
    })
}

fn stored_name(conn: &Connection, key: &str) -> Result<Option<String>> {
    conn.query_row(
        "SELECT name FROM habits WHERE name_key = ?1 AND archived_at IS NULL",
        [key],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

fn completions_between(
    conn: &Connection,
    key: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<HabitCompletionRow>> {
    let mut stmt = conn.prepare(
        "SELECT local_date, note, created_at FROM habit_checkins
         WHERE habit_key = ?1
           AND (?2 IS NULL OR local_date >= ?2)
           AND (?3 IS NULL OR local_date <= ?3)
         ORDER BY local_date",
    )?;
    let rows = stmt.query_map(params![key, from, to], read_completion)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

fn read_completion(row: &rusqlite::Row<'_>) -> rusqlite::Result<HabitCompletionRow> {
    Ok(HabitCompletionRow {
        date: row.get(0)?,
        note: row.get(1)?,
        recorded_at: row.get(2)?,
    })
}

fn list_on(conn: &Connection) -> Result<Vec<HabitRecord>> {
    let mut stmt = conn.prepare(
        "SELECT h.name, c.local_date, c.note
         FROM habits h
         INNER JOIN habit_checkins c ON c.habit_key = h.name_key
         WHERE h.archived_at IS NULL
         ORDER BY h.name, c.local_date",
    )?;
    let rows = stmt.query_map([], read_joined_row)?;
    let mut out = Vec::new();
    for row in rows {
        let (name, date, note) = row?;
        push_habit_row(&mut out, name, date, note);
    }
    Ok(out)
}

fn read_joined_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, Option<String>)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn push_habit_row(out: &mut Vec<HabitRecord>, name: String, date: String, note: Option<String>) {
    let checkin = HabitCheckin { date, note };
    match out.last_mut() {
        Some(row) if row.name == name => row.checkins.push(checkin),
        _ => out.push(HabitRecord {
            name,
            checkins: vec![checkin],
            reminder_times: Vec::new(),
            recurrence: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> UtcStamp {
        UtcStamp::from_civil_utc(2026, 12, 2, 18, 0, 0).unwrap()
    }

    #[test]
    fn habit_check_in_is_idempotent_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("liberado.db");
        {
            let outbox = Outbox::open(&path).unwrap();
            assert!(outbox.list_habits().unwrap().is_empty());

            let first = outbox
                .check_in_habit("Morning Walk", "2026-11-28", Some("brisk"), at(), "test")
                .unwrap();
            assert!(!first.already_checked_in);
            assert_eq!(first.record.name, "Morning Walk");
            assert_eq!(first.record.checkins.len(), 1);

            let again = outbox
                .check_in_habit("morning walk", "2026-11-28", Some("brisk"), at(), "test")
                .unwrap();
            assert!(again.already_checked_in);
            assert_eq!(again.record.name, "Morning Walk");
            assert_eq!(again.record.checkins.len(), 1);

            let noted = outbox
                .check_in_habit("Morning Walk", "2026-11-28", Some("longer"), at(), "test")
                .unwrap();
            assert!(noted.already_checked_in);
            assert_eq!(noted.record.checkins[0].note.as_deref(), Some("longer"));

            let next = outbox
                .check_in_habit("Morning Walk", "2026-11-29", Some("  "), at(), "test")
                .unwrap();
            assert!(!next.already_checked_in);
            assert_eq!(next.record.checkins.len(), 2);
            assert!(next.record.checkins[1].note.is_none());

            assert!(
                outbox
                    .check_in_habit(" ", "2026-11-29", None, at(), "test")
                    .is_err()
            );
            assert!(
                outbox
                    .check_in_habit("Wa\nlk", "2026-11-29", None, at(), "test")
                    .is_err()
            );
            assert!(
                outbox
                    .check_in_habit("Walk", "yesterday", None, at(), "test")
                    .is_err()
            );
            assert!(
                outbox
                    .check_in_habit("Walk", "2026-11-29", Some("bad\nnote"), at(), "test")
                    .is_err()
            );
        }

        let outbox = Outbox::open(&path).unwrap();
        let rows = outbox.list_habits().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Morning Walk");
        assert_eq!(rows[0].checkins.len(), 2);
        assert_eq!(rows[0].checkins[0].date, "2026-11-28");
        assert_eq!(rows[0].checkins[1].date, "2026-11-29");
        assert!(rows[0].checkins[1].note.is_none());
        assert!(rows[0].reminder_times.is_empty());
        assert!(rows[0].recurrence.is_none());
    }

    #[test]
    fn archive_hides_the_habit_and_a_second_archive_stays_archived() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
        outbox
            .check_in_habit("Sample", "2026-12-01", None, at(), "test")
            .unwrap();
        let stored = outbox.archive_habit("sample", at()).unwrap();
        assert_eq!(stored.as_deref(), Some("Sample"));
        assert!(outbox.list_habits().unwrap().is_empty());
        let again = outbox.archive_habit("Sample", at()).unwrap();
        assert_eq!(again.as_deref(), Some("Sample"));
        assert!(outbox.list_habits().unwrap().is_empty());
        assert!(outbox.archive_habit("Missing", at()).unwrap().is_none());
        assert!(
            outbox
                .set_habit_reminders("Sample", &["07:00".into()], at())
                .unwrap()
                .is_none()
        );
        assert!(
            outbox
                .habit_history("Sample", None, None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn check_in_restores_an_archived_habit_and_keeps_one_row() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("liberado.db");
        let outbox = Outbox::open(&path).unwrap();
        outbox
            .check_in_habit("Sample", "2026-12-01", None, at(), "test")
            .unwrap();
        assert!(outbox.archive_habit("Sample", at()).unwrap().is_some());
        assert!(outbox.list_habits().unwrap().is_empty());

        let restored = outbox
            .check_in_habit("sample", "2026-12-02", None, at(), "test")
            .unwrap();
        assert!(!restored.already_checked_in);
        assert_eq!(restored.record.name, "Sample");

        let listed = outbox.list_habits().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Sample");
        assert_eq!(listed[0].checkins.len(), 2);
        drop(outbox);

        let count: i64 = Connection::open(&path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM habits", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn reminder_times_replace_and_reject_bad_clocks() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
        outbox
            .check_in_habit("Sample", "2026-12-01", None, at(), "test")
            .unwrap();
        let first = outbox
            .set_habit_reminders("sample", &["07:00".into(), "22:00".into()], at())
            .unwrap()
            .unwrap();
        assert_eq!(first.times, ["07:00", "22:00"]);
        assert_eq!(
            outbox.list_habits().unwrap()[0].reminder_times,
            ["07:00", "22:00"]
        );
        let replaced = outbox
            .set_habit_reminders("Sample", &["08:15".into()], at())
            .unwrap()
            .unwrap();
        assert_eq!(replaced.times, ["08:15"]);
        let cleared = outbox
            .set_habit_reminders("Sample", &[], at())
            .unwrap()
            .unwrap();
        assert!(cleared.times.is_empty());
        assert!(outbox.list_habits().unwrap()[0].reminder_times.is_empty());
        assert!(outbox.list_habit_reminder_slots().unwrap().is_empty());
        for bad in ["7:00", "24:00", "07:60", "07:00:00", ""] {
            assert!(
                outbox
                    .set_habit_reminders("Sample", &[bad.into()], at())
                    .is_err(),
                "{bad}"
            );
        }
        assert!(
            outbox
                .set_habit_reminders("Sample", &["07:00".into(), "07:00".into()], at())
                .is_err()
        );
        assert!(
            outbox
                .set_habit_reminders("Missing", &["07:00".into()], at())
                .unwrap()
                .is_none()
        );
        let kept = outbox
            .set_habit_reminders("Sample", &[" 07:00 ".into(), "22:00".into()], at())
            .unwrap()
            .unwrap();
        assert_eq!(kept.times, ["07:00", "22:00"]);
        let slots = outbox.list_habit_reminder_slots().unwrap();
        assert_eq!(slots.len(), 2);
        assert_eq!(slots[0].local_time, "07:00");
        assert_eq!(slots[1].local_time, "22:00");
    }

    #[test]
    fn habit_history_is_one_habit_and_keeps_the_inclusive_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
        let when = stamp(at());
        outbox
            .check_in_habit("Morning Walk", "2026-11-29", None, at(), "test")
            .unwrap();
        outbox
            .check_in_habit("Morning Walk", "2026-11-28", Some("brisk"), at(), "test")
            .unwrap();
        outbox
            .check_in_habit("Read", "2026-11-28", Some("chapter"), at(), "test")
            .unwrap();

        assert!(outbox.habit_history("Swim", None, None).unwrap().is_none());
        assert!(
            outbox
                .habit_history("Morning Walk", Some("2026-11-29"), Some("2026-11-28"))
                .is_err()
        );
        assert!(
            outbox
                .habit_history("Morning Walk", Some("yesterday"), None)
                .is_err()
        );

        let all = outbox
            .habit_history("morning walk", None, None)
            .unwrap()
            .unwrap();
        assert_eq!(all.name, "Morning Walk");
        assert_eq!(all.completions.len(), 2);
        assert_eq!(all.completions[0].date, "2026-11-28");
        assert_eq!(all.completions[0].note.as_deref(), Some("brisk"));
        assert_eq!(all.completions[0].recorded_at, when);
        assert_eq!(all.completions[1].date, "2026-11-29");
        assert!(all.completions[1].note.is_none());

        let one_day = outbox
            .habit_history("Morning Walk", Some("2026-11-28"), Some("2026-11-28"))
            .unwrap()
            .unwrap();
        assert_eq!(one_day.completions.len(), 1);
        assert_eq!(one_day.completions[0].date, "2026-11-28");

        let both = outbox
            .habit_history("Morning Walk", Some("2026-11-28"), Some("2026-11-29"))
            .unwrap()
            .unwrap();
        assert_eq!(both.completions.len(), 2);

        let none = outbox
            .habit_history("Morning Walk", Some("2026-11-30"), Some("2026-11-30"))
            .unwrap()
            .unwrap();
        assert!(none.completions.is_empty());
        assert_eq!(none.name, "Morning Walk");
    }
}
