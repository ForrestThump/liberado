//! Current task rows and their history in `liberado.db`.
//!
//! The row is the task. `task_events` records create, complete, snooze, void, and archive.
//! A recurring complete leaves the row open and appends a completion event.
//! An archived row stays in the file. List, complete, snooze, and reopen leave it out.
//! Import can insert a row from a note line. It does not change a row that is
//! already stored, so a later edit of that note is not a second record.

use liberado_common::UtcStamp;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};
use crate::store::Outbox;
use crate::time::stamp;

pub const STATUS_OPEN: &str = "open";
pub const STATUS_DONE: &str = "done";
pub const STATUS_ARCHIVED: &str = "archived";
pub const EVENT_CREATE: &str = "create";
pub const EVENT_COMPLETE: &str = "complete";
pub const EVENT_SNOOZE: &str = "snooze";
pub const EVENT_VOID: &str = "void";
pub const EVENT_ARCHIVE: &str = "archive";

const TASK_COLUMNS: &str = "id, text, status, due_date, scheduled_date, done_date, priority, \
     recurrence, source_note_path, provenance, legacy_text_key, has_stable_id";

/// One current task row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    pub id: String,
    pub text: String,
    pub status: String,
    pub due_date: Option<String>,
    pub scheduled_date: Option<String>,
    pub done_date: Option<String>,
    pub priority: Option<String>,
    pub recurrence: Option<String>,
    pub source_note_path: String,
    pub provenance: String,
    pub legacy_text_key: Option<String>,
    pub has_stable_id: bool,
}

/// Fields for a new row or one import line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWrite {
    pub id: String,
    pub text: String,
    pub status: String,
    pub due_date: Option<String>,
    pub scheduled_date: Option<String>,
    pub done_date: Option<String>,
    pub priority: Option<String>,
    pub recurrence: Option<String>,
    pub source_note_path: String,
    pub provenance: String,
    pub legacy_text_key: Option<String>,
    pub has_stable_id: bool,
}

/// One history row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEvent {
    pub id: i64,
    pub task_id: String,
    pub kind: String,
    pub at: String,
    pub due_date: Option<String>,
    pub done_date: Option<String>,
    pub provenance: String,
}

/// Result of completing a stored task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskComplete {
    pub already_completed: bool,
    pub recurring: bool,
}

/// What one import line did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskImportOutcome {
    Imported,
    Skipped,
    Updated,
    Failed,
}

/// List filter. `status` `None` returns every status except archived.
pub struct TaskListQuery<'a> {
    pub status: Option<&'a str>,
    pub note_path: Option<&'a str>,
    pub limit: u32,
}

impl Outbox {
    /// Insert a task and a create event. An existing id inserts nothing.
    pub fn insert_task(&self, task: &TaskWrite, at: UtcStamp) -> Result<bool> {
        if !acceptable(task) {
            return Err(Error::Invalid(
                "task id, text, status, and source path are required".into(),
            ));
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        if get_on(&tx, &task.id)?.is_some() {
            return Ok(false);
        }
        if let Err(err) = insert_row(&tx, task, at) {
            return if is_constraint(&err) {
                Ok(false)
            } else {
                Err(err)
            };
        }
        insert_event(
            &tx,
            &task.id,
            EVENT_CREATE,
            at,
            None,
            None,
            &task.provenance,
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// One task by its stored id.
    pub fn get_task(&self, id: &str) -> Result<Option<TaskRecord>> {
        let conn = self.lock();
        get_on(&conn, id)
    }

    /// Tasks in due-date order, then note path, then text.
    ///
    /// Archived rows are left out of every filter.
    pub fn list_tasks(&self, query: &TaskListQuery<'_>) -> Result<Vec<TaskRecord>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks
             WHERE status != ?4
               AND (?1 IS NULL OR status = ?1)
               AND (?2 IS NULL OR source_note_path = ?2)
             ORDER BY COALESCE(due_date, '9999-99-99'), source_note_path, text
             LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![query.status, query.note_path, query.limit, STATUS_ARCHIVED],
            read_task,
        )?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// History for one task, oldest first.
    pub fn list_task_events(&self, task_id: &str) -> Result<Vec<TaskEvent>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, task_id, kind, at, due_date, done_date, provenance
             FROM task_events WHERE task_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([task_id], read_event)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Complete a task inside one transaction.
    ///
    /// A recurring row stays open. Each call appends a completion event.
    /// A done non-recurring row is unchanged.
    /// An archived row is left as it is and reported missing.
    pub fn complete_task(
        &self,
        id: &str,
        done_date: &str,
        at: UtcStamp,
        provenance: &str,
    ) -> Result<TaskComplete> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = required_task(&tx, id)?;
        ensure_active(&row)?;
        let outcome = if row.recurrence.is_some() {
            insert_event(
                &tx,
                id,
                EVENT_COMPLETE,
                at,
                None,
                Some(done_date),
                provenance,
            )?;
            TaskComplete {
                already_completed: false,
                recurring: true,
            }
        } else if row.status == STATUS_DONE {
            TaskComplete {
                already_completed: true,
                recurring: false,
            }
        } else {
            mark_done(&tx, id, done_date, at)?;
            insert_event(
                &tx,
                id,
                EVENT_COMPLETE,
                at,
                None,
                Some(done_date),
                provenance,
            )?;
            TaskComplete {
                already_completed: false,
                recurring: false,
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// Set the due date and append a snooze event.
    /// An archived row is left as it is and reported missing.
    pub fn snooze_task(
        &self,
        id: &str,
        due_date: &str,
        at: UtcStamp,
        provenance: &str,
    ) -> Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = required_task(&tx, id)?;
        ensure_active(&row)?;
        tx.execute(
            "UPDATE tasks SET due_date = ?1, updated_at = ?2 WHERE id = ?3",
            params![due_date, stamp(at), id],
        )?;
        insert_event(&tx, id, EVENT_SNOOZE, at, Some(due_date), None, provenance)?;
        tx.commit()?;
        Ok(())
    }

    /// Reopen a done task and append a void event. An open task is unchanged.
    /// An archived row is left as it is and reported missing.
    pub fn void_task(&self, id: &str, at: UtcStamp, provenance: &str) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = required_task(&tx, id)?;
        ensure_active(&row)?;
        if row.status != STATUS_DONE {
            return Ok(false);
        }
        tx.execute(
            "UPDATE tasks SET status = ?1, done_date = NULL, updated_at = ?2 WHERE id = ?3",
            params![STATUS_OPEN, stamp(at), id],
        )?;
        insert_event(&tx, id, EVENT_VOID, at, None, None, provenance)?;
        tx.commit()?;
        Ok(true)
    }

    /// Mark a task archived and append an archive event.
    ///
    /// A second call on an archived row changes nothing and returns false.
    pub fn archive_task(&self, id: &str, at: UtcStamp, provenance: &str) -> Result<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = required_task(&tx, id)?;
        if row.status == STATUS_ARCHIVED {
            return Ok(false);
        }
        tx.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![STATUS_ARCHIVED, stamp(at), id],
        )?;
        insert_event(&tx, id, EVENT_ARCHIVE, at, None, None, provenance)?;
        tx.commit()?;
        Ok(true)
    }

    /// Insert a task from one import line, or leave the stored row alone.
    ///
    /// A second call with the same identity does not import again. A line whose
    /// text or dates differ from the stored row does not change that row.
    /// The same stable id in another note fails.
    pub fn import_task_line(&self, task: &TaskWrite, at: UtcStamp) -> Result<TaskImportOutcome> {
        if !acceptable(task) {
            return Ok(TaskImportOutcome::Failed);
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let outcome = match find_import(&tx, task)? {
            Some(existing) => decide_existing(&tx, &existing, task, at)?,
            None => insert_imported(&tx, task, at)?,
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// Point an imported line's text key at the line after `#task` was removed.
    ///
    /// The task text stays. A second import finds the row by the new key and
    /// does not insert another row. `Ok(false)` when the row is missing or
    /// another row already owns `to`.
    pub fn retarget_legacy_text_key(&self, id: &str, to: &str, at: UtcStamp) -> Result<bool> {
        let key = to.trim();
        if key.is_empty() || id.trim().is_empty() {
            return Ok(false);
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let found: Option<Option<String>> = tx
            .query_row(
                "SELECT legacy_text_key FROM tasks WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = found else {
            return Ok(false);
        };
        if current.as_deref() == Some(key) {
            return Ok(true);
        }
        let updated = match tx.execute(
            "UPDATE tasks SET legacy_text_key = ?1, updated_at = ?2 WHERE id = ?3",
            params![key, stamp(at), id],
        ) {
            Ok(count) => count == 1,
            Err(err) if constraint_code(&err) => false,
            Err(err) => return Err(err.into()),
        };
        if updated {
            tx.commit()?;
        }
        Ok(updated)
    }
}

fn acceptable(task: &TaskWrite) -> bool {
    !task.id.trim().is_empty()
        && !task.text.trim().is_empty()
        && !task.source_note_path.trim().is_empty()
        && matches!(task.status.as_str(), STATUS_OPEN | STATUS_DONE)
}

fn required_task(conn: &Connection, id: &str) -> Result<TaskRecord> {
    get_on(conn, id)?.ok_or_else(|| Error::NotFound(format!("task '{id}' not found")))
}

fn ensure_active(row: &TaskRecord) -> Result<()> {
    if row.status == STATUS_ARCHIVED {
        let id = &row.id;
        return Err(Error::NotFound(format!("task '{id}' not found")));
    }
    Ok(())
}

fn mark_done(conn: &Connection, id: &str, done_date: &str, at: UtcStamp) -> Result<()> {
    conn.execute(
        "UPDATE tasks SET status = ?1, done_date = ?2, updated_at = ?3 WHERE id = ?4",
        params![STATUS_DONE, done_date, stamp(at), id],
    )?;
    Ok(())
}

fn find_import(conn: &Connection, task: &TaskWrite) -> Result<Option<TaskRecord>> {
    if task.has_stable_id {
        return get_on(conn, &task.id);
    }
    if let Some(row) = legacy_hit(conn, task)? {
        return Ok(Some(row));
    }
    get_on(conn, &task.id)
}

fn legacy_hit(conn: &Connection, task: &TaskWrite) -> Result<Option<TaskRecord>> {
    let Some(key) = filled(task.legacy_text_key.as_deref()) else {
        return Ok(None);
    };
    conn.query_row(
        &format!(
            "SELECT {TASK_COLUMNS} FROM tasks
             WHERE source_note_path = ?1 AND legacy_text_key = ?2"
        ),
        params![task.source_note_path, key],
        read_task,
    )
    .optional()
    .map_err(Into::into)
}

fn decide_existing(
    conn: &Connection,
    existing: &TaskRecord,
    task: &TaskWrite,
    at: UtcStamp,
) -> Result<TaskImportOutcome> {
    if existing.source_note_path != task.source_note_path {
        return Ok(TaskImportOutcome::Failed);
    }
    if !same_fields(existing, task) {
        return Ok(TaskImportOutcome::Skipped);
    }
    fill_legacy_key(conn, existing, task, at)
}

fn fill_legacy_key(
    conn: &Connection,
    existing: &TaskRecord,
    task: &TaskWrite,
    at: UtcStamp,
) -> Result<TaskImportOutcome> {
    let Some(key) = filled(task.legacy_text_key.as_deref()) else {
        return Ok(TaskImportOutcome::Skipped);
    };
    if existing.legacy_text_key.is_some() {
        return Ok(TaskImportOutcome::Skipped);
    }
    match conn.execute(
        "UPDATE tasks SET legacy_text_key = ?1, updated_at = ?2
         WHERE id = ?3 AND legacy_text_key IS NULL",
        params![key, stamp(at), existing.id],
    ) {
        Ok(1) => Ok(TaskImportOutcome::Updated),
        Ok(_) => Ok(TaskImportOutcome::Skipped),
        Err(err) if constraint_code(&err) => Ok(TaskImportOutcome::Failed),
        Err(err) => Err(err.into()),
    }
}

fn insert_imported(conn: &Connection, task: &TaskWrite, at: UtcStamp) -> Result<TaskImportOutcome> {
    if let Err(err) = insert_row(conn, task, at) {
        return if is_constraint(&err) {
            Ok(TaskImportOutcome::Failed)
        } else {
            Err(err)
        };
    }
    insert_event(
        conn,
        &task.id,
        EVENT_CREATE,
        at,
        None,
        None,
        &task.provenance,
    )?;
    Ok(TaskImportOutcome::Imported)
}

fn same_fields(existing: &TaskRecord, task: &TaskWrite) -> bool {
    existing.text == task.text
        && existing.status == task.status
        && existing.due_date == task.due_date
        && existing.scheduled_date == task.scheduled_date
        && existing.done_date == task.done_date
        && existing.priority == task.priority
        && existing.recurrence == task.recurrence
}

fn filled(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn insert_row(conn: &Connection, task: &TaskWrite, at: UtcStamp) -> Result<()> {
    let when = stamp(at);
    conn.execute(
        "INSERT INTO tasks(
            id, text, status, due_date, scheduled_date, done_date, priority, recurrence,
            source_note_path, provenance, legacy_text_key, has_stable_id, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
        params![
            task.id,
            task.text,
            task.status,
            task.due_date,
            task.scheduled_date,
            task.done_date,
            task.priority,
            task.recurrence,
            task.source_note_path,
            task.provenance,
            task.legacy_text_key,
            i64::from(task.has_stable_id),
            when,
        ],
    )?;
    Ok(())
}

fn insert_event(
    conn: &Connection,
    task_id: &str,
    kind: &str,
    at: UtcStamp,
    due_date: Option<&str>,
    done_date: Option<&str>,
    provenance: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO task_events(task_id, kind, at, due_date, done_date, provenance)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![task_id, kind, stamp(at), due_date, done_date, provenance],
    )?;
    Ok(())
}

fn get_on(conn: &Connection, id: &str) -> Result<Option<TaskRecord>> {
    conn.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id = ?1"),
        [id],
        read_task,
    )
    .optional()
    .map_err(Into::into)
}

fn read_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRecord> {
    let flag: i64 = row.get(11)?;
    Ok(TaskRecord {
        id: row.get(0)?,
        text: row.get(1)?,
        status: row.get(2)?,
        due_date: row.get(3)?,
        scheduled_date: row.get(4)?,
        done_date: row.get(5)?,
        priority: row.get(6)?,
        recurrence: row.get(7)?,
        source_note_path: row.get(8)?,
        provenance: row.get(9)?,
        legacy_text_key: row.get(10)?,
        has_stable_id: flag != 0,
    })
}

fn read_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskEvent> {
    Ok(TaskEvent {
        id: row.get(0)?,
        task_id: row.get(1)?,
        kind: row.get(2)?,
        at: row.get(3)?,
        due_date: row.get(4)?,
        done_date: row.get(5)?,
        provenance: row.get(6)?,
    })
}

fn is_constraint(err: &Error) -> bool {
    match err {
        Error::Db(inner) => constraint_code(inner),
        _ => false,
    }
}

fn constraint_code(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> UtcStamp {
        UtcStamp::from_civil_utc(2026, 12, 2, 18, 0, 0).unwrap()
    }

    fn sample(id: &str, path: &str) -> TaskWrite {
        TaskWrite {
            id: id.into(),
            text: "Pay water".into(),
            status: STATUS_OPEN.into(),
            due_date: Some("2026-12-01".into()),
            scheduled_date: None,
            done_date: None,
            priority: Some("high".into()),
            recurrence: None,
            source_note_path: path.into(),
            provenance: "test".into(),
            legacy_text_key: None,
            has_stable_id: true,
        }
    }

    fn open_db() -> (tempfile::TempDir, Outbox) {
        let dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
        (dir, outbox)
    }

    #[test]
    fn task_row_create_complete_snooze_and_void() {
        let (_dir, outbox) = open_db();
        let task = sample("lib-aabbccdd", "Tasks/Inbox.md");
        assert!(outbox.insert_task(&task, at()).unwrap());
        assert!(!outbox.insert_task(&task, at()).unwrap());

        let done = outbox
            .complete_task("lib-aabbccdd", "2026-12-02", at(), "test")
            .unwrap();
        assert!(!done.already_completed);
        assert!(!done.recurring);
        let again = outbox
            .complete_task("lib-aabbccdd", "2026-12-03", at(), "test")
            .unwrap();
        assert!(again.already_completed);

        outbox
            .snooze_task("lib-aabbccdd", "2026-12-05", at(), "test")
            .unwrap();
        assert!(outbox.void_task("lib-aabbccdd", at(), "test").unwrap());
        assert!(!outbox.void_task("lib-aabbccdd", at(), "test").unwrap());

        let row = outbox.get_task("lib-aabbccdd").unwrap().unwrap();
        assert_eq!(row.status, STATUS_OPEN);
        assert_eq!(row.due_date.as_deref(), Some("2026-12-05"));
        assert!(row.done_date.is_none());
        let kinds: Vec<_> = outbox
            .list_task_events("lib-aabbccdd")
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            kinds,
            vec![EVENT_CREATE, EVENT_COMPLETE, EVENT_SNOOZE, EVENT_VOID]
        );
    }

    #[test]
    fn recurring_complete_leaves_the_row_open_and_appends_a_completion() {
        let (_dir, outbox) = open_db();
        let mut task = sample("lib-recur0001", "Tasks/Inbox.md");
        task.recurrence = Some("every week".into());
        assert!(outbox.insert_task(&task, at()).unwrap());
        let first = outbox
            .complete_task("lib-recur0001", "2026-12-02", at(), "test")
            .unwrap();
        let second = outbox
            .complete_task("lib-recur0001", "2026-12-09", at(), "test")
            .unwrap();
        assert!(first.recurring && second.recurring);
        assert!(!first.already_completed && !second.already_completed);
        let row = outbox.get_task("lib-recur0001").unwrap().unwrap();
        assert_eq!(row.status, STATUS_OPEN);
        assert!(row.done_date.is_none());
        let completes = outbox
            .list_task_events("lib-recur0001")
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EVENT_COMPLETE)
            .count();
        assert_eq!(completes, 2);
    }

    #[test]
    fn import_keeps_the_stored_row_when_the_line_changes() {
        let (_dir, outbox) = open_db();
        let task = sample("lib-aabbccdd", "Tasks/Inbox.md");
        assert_eq!(
            outbox.import_task_line(&task, at()).unwrap(),
            TaskImportOutcome::Imported
        );
        assert_eq!(
            outbox.import_task_line(&task, at()).unwrap(),
            TaskImportOutcome::Skipped
        );

        let mut changed = task.clone();
        changed.text = "Pay the water bill".into();
        changed.status = STATUS_DONE.into();
        changed.done_date = Some("2026-12-02".into());
        assert_eq!(
            outbox.import_task_line(&changed, at()).unwrap(),
            TaskImportOutcome::Skipped
        );
        let row = outbox.get_task("lib-aabbccdd").unwrap().unwrap();
        assert_eq!(row.text, "Pay water");
        assert_eq!(row.status, STATUS_OPEN);

        let mut other_note = task.clone();
        other_note.source_note_path = "Notes/Other.md".into();
        assert_eq!(
            outbox.import_task_line(&other_note, at()).unwrap(),
            TaskImportOutcome::Failed
        );
        assert_eq!(
            outbox
                .list_tasks(&TaskListQuery {
                    status: None,
                    note_path: None,
                    limit: 10,
                })
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn import_assigns_a_text_identity_once_and_can_record_a_legacy_key() {
        let (_dir, outbox) = open_db();
        let mut task = sample("line-aabbccdd", "Tasks/Inbox.md");
        task.has_stable_id = false;
        task.legacy_text_key = Some("Pay water".into());
        assert_eq!(
            outbox.import_task_line(&task, at()).unwrap(),
            TaskImportOutcome::Imported
        );
        assert_eq!(
            outbox.import_task_line(&task, at()).unwrap(),
            TaskImportOutcome::Skipped
        );
        let stored = outbox.get_task("line-aabbccdd").unwrap().unwrap();
        assert_eq!(stored.legacy_text_key.as_deref(), Some("Pay water"));
        assert!(!stored.has_stable_id);

        let mut stable = sample("lib-legacy01", "Tasks/Inbox.md");
        stable.legacy_text_key = None;
        assert!(outbox.insert_task(&stable, at()).unwrap());
        stable.legacy_text_key = Some("Pay water bill".into());
        assert_eq!(
            outbox.import_task_line(&stable, at()).unwrap(),
            TaskImportOutcome::Updated
        );
        let filled = outbox.get_task("lib-legacy01").unwrap().unwrap();
        assert_eq!(filled.text, "Pay water");
        assert_eq!(filled.legacy_text_key.as_deref(), Some("Pay water bill"));
        assert_eq!(
            outbox.import_task_line(&stable, at()).unwrap(),
            TaskImportOutcome::Skipped
        );

        let mut blank = sample("lib-blank0001", "Tasks/Inbox.md");
        blank.text = " ".into();
        assert_eq!(
            outbox.import_task_line(&blank, at()).unwrap(),
            TaskImportOutcome::Failed
        );
        assert!(outbox.get_task("lib-blank0001").unwrap().is_none());
    }

    fn listed(outbox: &Outbox, status: Option<&str>) -> Vec<TaskRecord> {
        outbox
            .list_tasks(&TaskListQuery {
                status,
                note_path: None,
                limit: 10,
            })
            .unwrap()
    }

    #[test]
    fn archive_marks_the_row_and_a_second_call_appends_no_event() {
        let (_dir, outbox) = open_db();
        let open = sample("lib-stillopen", "Tasks/Other.md");
        assert!(outbox.insert_task(&open, at()).unwrap());
        let task = sample("lib-archive1", "Tasks/Inbox.md");
        assert!(outbox.insert_task(&task, at()).unwrap());

        assert!(outbox.archive_task("lib-archive1", at(), "test").unwrap());
        assert!(!outbox.archive_task("lib-archive1", at(), "test").unwrap());
        let row = outbox.get_task("lib-archive1").unwrap().unwrap();
        assert_eq!(row.status, STATUS_ARCHIVED);
        assert_eq!(row.due_date.as_deref(), Some("2026-12-01"));
        let kinds: Vec<_> = outbox
            .list_task_events("lib-archive1")
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            kinds,
            vec![EVENT_CREATE.to_string(), EVENT_ARCHIVE.to_string()]
        );
        assert_eq!(listed(&outbox, None).len(), 1);
        assert_eq!(listed(&outbox, Some(STATUS_OPEN))[0].id, "lib-stillopen");
        assert!(listed(&outbox, Some(STATUS_DONE)).is_empty());
        assert!(listed(&outbox, Some(STATUS_ARCHIVED)).is_empty());
        assert!(matches!(
            outbox.archive_task("lib-missing", at(), "test"),
            Err(Error::NotFound(_))
        ));
    }

    #[test]
    fn complete_snooze_and_reopen_leave_an_archived_row_unchanged() {
        let (_dir, outbox) = open_db();
        let mut recurring = sample("lib-archrec1", "Tasks/Inbox.md");
        recurring.recurrence = Some("every week".into());
        assert!(outbox.insert_task(&recurring, at()).unwrap());
        let done = sample("lib-archdone", "Tasks/Done.md");
        assert!(outbox.insert_task(&done, at()).unwrap());
        outbox
            .complete_task("lib-archdone", "2026-12-02", at(), "test")
            .unwrap();
        assert!(outbox.archive_task("lib-archrec1", at(), "test").unwrap());
        assert!(outbox.archive_task("lib-archdone", at(), "test").unwrap());

        assert!(matches!(
            outbox.complete_task("lib-archrec1", "2026-12-03", at(), "test"),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            outbox.snooze_task("lib-archrec1", "2026-12-09", at(), "test"),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            outbox.void_task("lib-archdone", at(), "test"),
            Err(Error::NotFound(_))
        ));
        let recurring_row = outbox.get_task("lib-archrec1").unwrap().unwrap();
        assert_eq!(recurring_row.status, STATUS_ARCHIVED);
        assert!(recurring_row.done_date.is_none());
        assert_eq!(recurring_row.due_date.as_deref(), Some("2026-12-01"));
        let done_row = outbox.get_task("lib-archdone").unwrap().unwrap();
        assert_eq!(done_row.status, STATUS_ARCHIVED);
        assert_eq!(done_row.done_date.as_deref(), Some("2026-12-02"));
        assert_eq!(outbox.list_task_events("lib-archrec1").unwrap().len(), 2);
        assert_eq!(outbox.list_task_events("lib-archdone").unwrap().len(), 3);
        assert!(listed(&outbox, Some(STATUS_DONE)).is_empty());
    }
}
