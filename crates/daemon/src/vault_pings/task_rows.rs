//! The task rows of `liberado.db` for the lines the import took.
//!
//! The one-time import stores one row per task line and then drops the
//! `#task` tag from that line. The three daemon surfaces walk the notes and
//! keep what the Obsidian Tasks global filter accepts, so a line that lost
//! its tag left the digest, the due reminders and the completion log. This
//! module reads the rows and answers the question those surfaces ask: does a
//! row stand for this line?
//!
//! The vault stays the source of the line. A row holds no time of day, no
//! start date and no list structure, so the surfaces read the schedule from
//! the note. The row says which lines are tasks and whether they are open.
//!
//! A row stands for a line while the line carries its identity: the `^lib-`
//! block id of the line, or the text key the import stored for a line that
//! has no block id. An Obsidian edit that changes the text of such a line
//! breaks the link. The roadmap defers that rule to a later row.
//!
//! Three limits follow from that identity, and each one hides a line:
//!
//! - A row is read by the note path the import stored. A note that was
//!   renamed, moved or deleted leaves its rows behind, and so does a note the
//!   daemon walker skips: `00 - Meta`, `Legal`, `.trash`, a dot directory, and
//!   a `proposals` folder below the vault root. The import reads those notes,
//!   so it gave those lines a row and dropped the `#task` tag from them, and
//!   the three surfaces never open the note. The read compares the stored path
//!   with the paths the walker visits and logs how many rows stand in a note
//!   the daemon does not read. Because that comparison is by name, a rename
//!   that changes only letter case is reported too.
//! - The text key is the description of the line, not the line. A second line
//!   in the same note with the same description stands on the same row, and a
//!   done row closes it. The import compares the fields of the row with the
//!   line before it trusts the key; this read does not.
//! - An archived row is not read, so the line of an archived row is not a
//!   task.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use liberado_outbox::{Outbox, STATUS_DONE, TaskListQuery, TaskRecord, task_identity_key};
use turbovault_core::TaskItem;
use turbovault_plugin_tasks::TasksConfig;

use super::walk::markdown_note_paths;

/// The most rows one read returns.
///
/// The read orders rows by due date, so a read that stops here leaves out the
/// rows with no due date first. The read asks for one row more than this and
/// logs only when that row came back, so the log means that a row was left out
/// and not that the database may hold one more.
const ROW_LIMIT: u32 = 10_000;

/// The most note paths one warning names.
const ORPHAN_SAMPLE: usize = 10;

/// What the surfaces read for one task line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TaskState {
    /// The line is not a task for these surfaces.
    NotATask,
    /// The line is a task and it is open.
    Open,
    /// The line is a task and it is closed.
    Closed,
}

/// What one task row says about its task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowState {
    /// The task is still open.
    Open,
    /// The task is done.
    Done,
}

/// The task rows of every note, grouped by the note they belong to.
#[derive(Debug, Default)]
pub(crate) struct TaskRows {
    notes: HashMap<String, NoteRows>,
}

/// The rows of one note.
#[derive(Debug, Default)]
struct NoteRows {
    /// Rows whose line carries a `^lib-` block id, by that id.
    stable: HashMap<String, TaskRecord>,
    /// Rows whose line carries no block id, by the text key of that line.
    by_text: HashMap<String, TaskRecord>,
}

impl TaskRows {
    /// Read every task row from the database.
    ///
    /// No database means no rows. The vault walk then decides alone.
    pub(crate) fn read(
        outbox: Option<&Outbox>,
        root: &Path,
    ) -> Result<Self, liberado_outbox::Error> {
        let rows = Self::read_up_to(outbox, ROW_LIMIT)?;
        rows.warn_about_notes_the_daemon_does_not_read(root);
        Ok(rows)
    }

    /// The rows of the database, or no rows when the read fails.
    ///
    /// A read that fails leaves the vault walk alone: the surfaces still read
    /// the notes, and the lines the import took stay out of that pass. The
    /// digest and the due reminders fail this way. The completion log does not
    /// use this: it applies no note when the read fails, because it keeps a
    /// fingerprint and a snapshot per note and a pass on no rows would advance
    /// both.
    pub(crate) fn read_or_default(outbox: Option<&Outbox>, root: &Path) -> Self {
        match Self::read(outbox, root) {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(error = %err, "task rows read failed");
                Self::default()
            }
        }
    }

    /// Read at most `limit` rows.
    ///
    /// The read asks for one row more than `limit`. A row was left out only
    /// when that extra row came back, so a database that holds exactly `limit`
    /// rows says nothing. A missing row hides its line from the digest, the due
    /// reminders and the completion log, because the import dropped the
    /// `#task` tag from that line, so the read says so in the log.
    fn read_up_to(outbox: Option<&Outbox>, limit: u32) -> Result<Self, liberado_outbox::Error> {
        let Some(outbox) = outbox else {
            return Ok(Self::default());
        };
        let mut rows = outbox.list_tasks(&TaskListQuery {
            status: None,
            note_path: None,
            limit: limit.saturating_add(1),
            offset: 0,
        })?;
        if rows.len() as u64 > u64::from(limit) {
            tracing::warn!(
                limit,
                "the task row read left rows out, so some imported task lines are missing from the digest, the due reminders and the completion log"
            );
            rows.truncate(limit as usize);
        }
        Ok(Self::from_rows(rows))
    }

    fn from_rows(rows: Vec<TaskRecord>) -> Self {
        let mut notes: HashMap<String, NoteRows> = HashMap::new();
        for row in rows {
            let note = notes.entry(row.source_note_path.clone()).or_default();
            if row.has_stable_id {
                note.stable.insert(row.id.clone(), row);
            } else if let Some(key) = row.legacy_text_key.clone() {
                note.by_text.insert(key, row);
            }
        }
        Self { notes }
    }

    /// What the row of that line says, when a row stands for it.
    fn row_state(&self, path: &str, line: &str) -> Option<RowState> {
        let row = self.notes.get(path)?.row_for(line)?;
        Some(if row.status == STATUS_DONE {
            RowState::Done
        } else {
            RowState::Open
        })
    }

    /// Say how many rows stand in a note the daemon does not read.
    ///
    /// A row is read by the note path the import stored. A note that was
    /// renamed, moved or deleted leaves its rows behind, and so does a note the
    /// daemon walker skips. The line that lost its `#task` tag then leaves the
    /// digest, the due reminders and the completion log with nothing to show
    /// for it.
    ///
    /// The paths the walker visits decide this, and not the filesystem, so the
    /// check and the lookup of a row agree on the name of a note. A rename
    /// that changes only letter case therefore reports its row instead of
    /// losing it in silence, on a filesystem that ignores case too.
    ///
    /// A path this process has already reported is left out, so a note that
    /// stays unread does not warn on every tick. The log names at most
    /// [`ORPHAN_SAMPLE`] paths and says how many more it left out.
    fn warn_about_notes_the_daemon_does_not_read(&self, root: &Path) {
        let read: HashSet<String> = markdown_note_paths(root).into_iter().collect();
        let mut unread: Vec<(&str, usize)> = Vec::new();
        for (path, note) in &self.notes {
            if read.contains(path.as_str()) || already_reported(root, path) {
                continue;
            }
            unread.push((path.as_str(), note.stable.len() + note.by_text.len()));
        }
        if unread.is_empty() {
            return;
        }
        unread.sort_unstable();
        let notes = unread.len();
        let rows: usize = unread.iter().map(|(_, rows)| *rows).sum();
        let mut sample = unread
            .iter()
            .take(ORPHAN_SAMPLE)
            .map(|(path, _)| *path)
            .collect::<Vec<_>>()
            .join(", ");
        let more = notes.saturating_sub(ORPHAN_SAMPLE);
        if more > 0 {
            sample.push_str(&format!(" and {more} more"));
        }
        tracing::warn!(
            notes,
            rows,
            paths = %sample,
            "task rows stand in notes the daemon does not read, so those lines are missing from the digest, the due reminders and the completion log"
        );
        mark_reported(root, &unread);
    }
}

/// The note paths this process has already reported, by vault root.
///
/// A pass reads the rows on every tick, so a note that stays unread would
/// otherwise warn twice a minute for as long as it stands. The key holds the
/// vault root, so a second vault in the same process is reported on its own.
static REPORTED: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();

fn reported() -> &'static Mutex<HashSet<(String, String)>> {
    REPORTED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn already_reported(root: &Path, path: &str) -> bool {
    let key = (root.to_string_lossy().into_owned(), path.to_string());
    let set = match reported().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    set.contains(&key)
}

fn mark_reported(root: &Path, unread: &[(&str, usize)]) {
    let root = root.to_string_lossy().into_owned();
    let mut set = match reported().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    for (path, _) in unread {
        set.insert((root.clone(), (*path).to_string()));
    }
}

impl NoteRows {
    /// The row that stands for this line.
    fn row_for(&self, line: &str) -> Option<&TaskRecord> {
        if let Some(row) = stable_id(line).and_then(|id| self.stable.get(id)) {
            return Some(row);
        }
        task_identity_key(line).and_then(|key| self.by_text.get(&key))
    }
}

/// The rule one note is read by.
///
/// The global filter decides for a line the import has not taken. A task row
/// decides for a line the import took: the import dropped the `#task` tag,
/// so the filter no longer sees that line.
pub(crate) struct NoteTasks<'a> {
    config: &'a TasksConfig,
    rows: &'a TaskRows,
    path: &'a str,
}

impl<'a> NoteTasks<'a> {
    /// The rule for the note at `path`.
    pub(crate) fn new(config: &'a TasksConfig, rows: &'a TaskRows, path: &'a str) -> Self {
        Self { config, rows, path }
    }

    /// The note the rule reads.
    pub(crate) fn path(&self) -> &str {
        self.path
    }

    /// The text the digest shows for this task.
    pub(crate) fn display_text(&self, task: &TaskItem) -> String {
        self.config.display_text(task)
    }

    /// What the surfaces read for the task on `line`.
    ///
    /// A row stands for the line: the row says whether the task is open, and
    /// the line says whether the checkbox is open. The task is open when both
    /// are.
    pub(crate) fn state(&self, line: &str, task: &TaskItem) -> TaskState {
        match self.rows.row_state(self.path, line) {
            Some(RowState::Open) => line_state(task),
            Some(RowState::Done) => TaskState::Closed,
            None if self.config.accepts(task) => line_state(task),
            None => TaskState::NotATask,
        }
    }
}

/// The state of a task whose open or closed state the line decides.
fn line_state(task: &TaskItem) -> TaskState {
    if task.status.is_open() {
        TaskState::Open
    } else {
        TaskState::Closed
    }
}

/// The `lib-` block id of a task line, when it has one.
///
/// The import keeps a `^lib-` id and stores it as the row id. The id is the
/// last token of the line, the same place the importer reads it.
fn stable_id(line: &str) -> Option<&str> {
    let token = line.split_whitespace().last()?;
    token.strip_prefix('^').filter(|id| id.starts_with("lib-"))
}

#[cfg(test)]
#[path = "task_rows_tests.rs"]
mod task_rows_tests;
