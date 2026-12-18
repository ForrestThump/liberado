//! Current task rows and their history in `liberado.db`.
//!
//! The row is the task. `task_events` records create, edit, complete, snooze, void, and archive.
//! A recurring complete leaves the row open and appends a completion event.
//! An archived row stays in the file. List, complete, snooze, reopen, and update leave it out.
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
pub const EVENT_EDIT: &str = "edit";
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

/// Editable fields for an existing task row.
///
/// An outer `None` leaves the stored field as it is. An outer `Some(None)`
/// clears a date or the priority. An update with every field `None` fails.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskUpdate {
    pub text: Option<String>,
    pub due_date: Option<Option<String>>,
    pub scheduled_date: Option<Option<String>>,
    pub priority: Option<Option<String>>,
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
    /// Rows to skip before the first returned row. Zero starts at the first row.
    pub offset: u32,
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

    /// Tasks in due-date order, then note path, then text, then id.
    ///
    /// The id tiebreaker keeps offset pages deterministic when rows tie on the sort fields.
    /// Archived rows are left out of every filter.
    pub fn list_tasks(&self, query: &TaskListQuery<'_>) -> Result<Vec<TaskRecord>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM tasks
             WHERE status != ?4
               AND (?1 IS NULL OR status = ?1)
               AND (?2 IS NULL OR source_note_path = ?2)
             ORDER BY COALESCE(due_date, '9999-99-99'), source_note_path, text, id
             LIMIT ?3 OFFSET ?5"
        ))?;
        let rows = stmt.query_map(
            params![
                query.status,
                query.note_path,
                query.limit,
                STATUS_ARCHIVED,
                query.offset
            ],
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

    /// Replace editable fields on one task row and append an edit event.
    ///
    /// An archived row is left as it is and reported missing.
    pub fn update_task(
        &self,
        id: &str,
        update: &TaskUpdate,
        at: UtcStamp,
        provenance: &str,
    ) -> Result<()> {
        let update = validate_update(update)?;
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let row = required_task(&tx, id)?;
        ensure_active(&row)?;
        apply_update(&tx, &row, &update, at, provenance)?;
        tx.commit()?;
        Ok(())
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
}

fn acceptable(task: &TaskWrite) -> bool {
    !task.id.trim().is_empty()
        && !task.text.trim().is_empty()
        && !task.source_note_path.trim().is_empty()
        && matches!(task.status.as_str(), STATUS_OPEN | STATUS_DONE)
}

fn validate_update(update: &TaskUpdate) -> Result<TaskUpdate> {
    if update.text.is_none()
        && update.due_date.is_none()
        && update.scheduled_date.is_none()
        && update.priority.is_none()
    {
        return Err(Error::Invalid("no task fields to update".into()));
    }
    Ok(TaskUpdate {
        text: update.text.as_deref().map(validate_task_text).transpose()?,
        due_date: validate_update_date(update.due_date.as_ref(), "due_date")?,
        scheduled_date: validate_update_date(update.scheduled_date.as_ref(), "scheduled_date")?,
        priority: validate_update_priority(update.priority.as_ref())?,
    })
}

fn validate_task_text(raw: &str) -> Result<String> {
    let text = raw.trim();
    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return Err(Error::Invalid(
            "task text must be one non-empty line".into(),
        ));
    }
    Ok(text.to_string())
}

fn validate_update_date(
    field: Option<&Option<String>>,
    name: &str,
) -> Result<Option<Option<String>>> {
    let Some(value) = field else {
        return Ok(None);
    };
    let Some(raw) = value else {
        return Ok(Some(None));
    };
    let date = raw
        .trim()
        .parse::<jiff::civil::Date>()
        .map_err(|_| Error::Invalid(format!("{name} must be YYYY-MM-DD: '{raw}'")))?;
    Ok(Some(Some(date.to_string())))
}

fn validate_update_priority(field: Option<&Option<String>>) -> Result<Option<Option<String>>> {
    let Some(value) = field else {
        return Ok(None);
    };
    let Some(raw) = value else {
        return Ok(Some(None));
    };
    let label = raw.trim().to_ascii_lowercase();
    match label.as_str() {
        "" | "normal" => Ok(Some(None)),
        "highest" | "high" | "medium" | "low" | "lowest" => Ok(Some(Some(label))),
        _ => Err(Error::Invalid(format!(
            "unknown task priority '{raw}' (expected highest, high, medium, normal, low, lowest)"
        ))),
    }
}

fn apply_update(
    conn: &Connection,
    row: &TaskRecord,
    update: &TaskUpdate,
    at: UtcStamp,
    provenance: &str,
) -> Result<()> {
    let text = update.text.as_deref().unwrap_or(&row.text);
    let due_date = pick(update.due_date.as_ref(), row.due_date.as_deref());
    let scheduled_date = pick(
        update.scheduled_date.as_ref(),
        row.scheduled_date.as_deref(),
    );
    let priority = pick(update.priority.as_ref(), row.priority.as_deref());
    conn.execute(
        "UPDATE tasks SET text = ?1, due_date = ?2, scheduled_date = ?3, priority = ?4,
         provenance = ?5, updated_at = ?6 WHERE id = ?7",
        params![
            text,
            due_date,
            scheduled_date,
            priority,
            provenance,
            stamp(at),
            row.id
        ],
    )?;
    insert_event(conn, &row.id, EVENT_EDIT, at, due_date, None, provenance)?;
    Ok(())
}

fn pick<'a>(field: Option<&'a Option<String>>, kept: Option<&'a str>) -> Option<&'a str> {
    match field {
        Some(value) => value.as_deref(),
        None => kept,
    }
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
                    offset: 0,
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
                offset: 0,
            })
            .unwrap()
    }

    #[test]
    fn task_list_orders_ties_by_id_across_pages() {
        let (_dir, outbox) = open_db();
        for id in ["lib-tie-d", "lib-tie-b", "lib-tie-a", "lib-tie-c"] {
            let mut task = sample(id, "Tasks/Inbox.md");
            task.text = "Same task".into();
            assert!(outbox.insert_task(&task, at()).unwrap());
        }
        let page = |offset| {
            outbox
                .list_tasks(&TaskListQuery {
                    status: None,
                    note_path: None,
                    limit: 2,
                    offset,
                })
                .unwrap()
                .into_iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(page(0), vec!["lib-tie-a", "lib-tie-b"]);
        assert_eq!(page(2), vec!["lib-tie-c", "lib-tie-d"]);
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

    #[test]
    fn update_changes_given_fields_and_appends_an_edit_event() {
        let (_dir, outbox) = open_db();
        let task = sample("lib-edit0001", "Tasks/Inbox.md");
        assert!(outbox.insert_task(&task, at()).unwrap());
        let later = UtcStamp::from_civil_utc(2026, 12, 3, 9, 30, 0).unwrap();
        let update = TaskUpdate {
            text: Some("Pay the water bill".into()),
            due_date: Some(Some("2026-12-10".into())),
            scheduled_date: Some(Some("2026-12-05".into())),
            priority: Some(None),
        };
        outbox
            .update_task("lib-edit0001", &update, later, "edit-test")
            .unwrap();

        let row = outbox.get_task("lib-edit0001").unwrap().unwrap();
        assert_eq!(row.text, "Pay the water bill");
        assert_eq!(row.due_date.as_deref(), Some("2026-12-10"));
        assert_eq!(row.scheduled_date.as_deref(), Some("2026-12-05"));
        assert!(row.priority.is_none());
        assert_eq!(row.status, STATUS_OPEN);
        assert_eq!(row.provenance, "edit-test");

        let events = outbox.list_task_events("lib-edit0001").unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].kind, EVENT_EDIT);
        assert_eq!(events[1].due_date.as_deref(), Some("2026-12-10"));
        assert_eq!(events[1].provenance, "edit-test");
        assert!(events[1].done_date.is_none());
    }

    #[test]
    fn update_leaves_fields_that_are_not_given_alone() {
        let (_dir, outbox) = open_db();
        let mut task = sample("lib-edit0002", "Tasks/Inbox.md");
        task.scheduled_date = Some("2026-12-04".into());
        assert!(outbox.insert_task(&task, at()).unwrap());
        let clear_due = TaskUpdate {
            due_date: Some(None),
            ..TaskUpdate::default()
        };
        outbox
            .update_task("lib-edit0002", &clear_due, at(), "test")
            .unwrap();

        let row = outbox.get_task("lib-edit0002").unwrap().unwrap();
        assert_eq!(row.text, "Pay water");
        assert!(row.due_date.is_none());
        assert_eq!(row.scheduled_date.as_deref(), Some("2026-12-04"));
        assert_eq!(row.priority.as_deref(), Some("high"));
    }

    #[test]
    fn update_normalizes_priority_labels() {
        let (_dir, outbox) = open_db();
        let task = sample("lib-edit0003", "Tasks/Inbox.md");
        assert!(outbox.insert_task(&task, at()).unwrap());
        let upper = TaskUpdate {
            priority: Some(Some("HIGH".into())),
            ..TaskUpdate::default()
        };
        outbox
            .update_task("lib-edit0003", &upper, at(), "test")
            .unwrap();
        let row = outbox.get_task("lib-edit0003").unwrap().unwrap();
        assert_eq!(row.priority.as_deref(), Some("high"));

        let normal = TaskUpdate {
            priority: Some(Some("normal".into())),
            ..TaskUpdate::default()
        };
        outbox
            .update_task("lib-edit0003", &normal, at(), "test")
            .unwrap();
        let row = outbox.get_task("lib-edit0003").unwrap().unwrap();
        assert!(row.priority.is_none());
    }

    #[test]
    fn update_rejects_an_empty_or_invalid_change_and_keeps_the_row() {
        let (_dir, outbox) = open_db();
        let task = sample("lib-edit0004", "Tasks/Inbox.md");
        assert!(outbox.insert_task(&task, at()).unwrap());
        let bad = [
            TaskUpdate::default(),
            TaskUpdate {
                text: Some("  ".into()),
                ..TaskUpdate::default()
            },
            TaskUpdate {
                text: Some("one\ntwo".into()),
                ..TaskUpdate::default()
            },
            TaskUpdate {
                due_date: Some(Some("12/10/2026".into())),
                ..TaskUpdate::default()
            },
            TaskUpdate {
                scheduled_date: Some(Some("2026-02-30".into())),
                ..TaskUpdate::default()
            },
            TaskUpdate {
                priority: Some(Some("urgent".into())),
                ..TaskUpdate::default()
            },
        ];
        for update in bad {
            assert!(
                matches!(
                    outbox.update_task("lib-edit0004", &update, at(), "test"),
                    Err(Error::Invalid(_))
                ),
                "update should fail: {update:?}"
            );
        }
        let row = outbox.get_task("lib-edit0004").unwrap().unwrap();
        assert_eq!(row.text, "Pay water");
        assert_eq!(row.priority.as_deref(), Some("high"));
        assert_eq!(outbox.list_task_events("lib-edit0004").unwrap().len(), 1);
    }

    #[test]
    fn update_reports_missing_and_archived_rows_as_not_found() {
        let (_dir, outbox) = open_db();
        let task = sample("lib-edit0005", "Tasks/Inbox.md");
        assert!(outbox.insert_task(&task, at()).unwrap());
        assert!(outbox.archive_task("lib-edit0005", at(), "test").unwrap());
        let update = TaskUpdate {
            text: Some("Changed".into()),
            ..TaskUpdate::default()
        };
        assert!(matches!(
            outbox.update_task("lib-missing", &update, at(), "test"),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            outbox.update_task("lib-edit0005", &update, at(), "test"),
            Err(Error::NotFound(_))
        ));
        let row = outbox.get_task("lib-edit0005").unwrap().unwrap();
        assert_eq!(row.text, "Pay water");
        assert_eq!(row.status, STATUS_ARCHIVED);
        assert_eq!(outbox.list_task_events("lib-edit0005").unwrap().len(), 2);
    }
}
