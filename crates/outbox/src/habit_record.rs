//! Habit rows and check-ins in `liberado.db`.
//!
//! The row is the habit. `habit_checkins` stores one local date per habit.
//! A streak is derived from those dates. This module does not read a note
//! and does not import one.

use jiff::civil::Date;
use liberado_common::UtcStamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};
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
}

/// Result of writing one check-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HabitCheckinOutcome {
    pub already_checked_in: bool,
    pub record: HabitRecord,
}

impl Outbox {
    /// Insert a check-in for `name` on `date`.
    ///
    /// The first call creates the habit. The same name in any ASCII case is
    /// the same habit, and the stored spelling is the first one. The same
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

    /// Every habit, by display name, with check-in days oldest first.
    pub fn list_habits(&self) -> Result<Vec<HabitRecord>> {
        let conn = self.lock();
        list_on(&conn)
    }
}

fn validate_name(raw: &str) -> Result<String> {
    let name = raw.trim();
    if name.is_empty() || name.contains('\n') || name.contains('\r') {
        return Err(Error::Invalid(
            "habit name must be one non-empty line".into(),
        ));
    }
    Ok(name.to_string())
}

fn validate_date(raw: &str) -> Result<String> {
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

fn habit_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn ensure_habit(conn: &Connection, name: &str, at: UtcStamp) -> Result<String> {
    let key = habit_key(name);
    if habit_exists(conn, &key)? {
        return Ok(key);
    }
    let when = stamp(at);
    conn.execute(
        "INSERT INTO habits(name_key, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![key, name, when],
    )?;
    Ok(key)
}

fn habit_exists(conn: &Connection, key: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM habits WHERE name_key = ?1",
        [key],
        |row| row.get(0),
    )?;
    Ok(count > 0)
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

fn touch_habit(conn: &Connection, key: &str, at: UtcStamp) -> Result<()> {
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

fn list_on(conn: &Connection) -> Result<Vec<HabitRecord>> {
    let mut stmt = conn.prepare(
        "SELECT h.name, c.local_date, c.note
         FROM habits h
         INNER JOIN habit_checkins c ON c.habit_key = h.name_key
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
    }
}
