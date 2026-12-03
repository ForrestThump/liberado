//! One-time import of checkbox lines into `liberado.db`.
//!
//! The walk matches the notes `list_tasks` used to read. A `^lib-` id is kept.
//! A line with no block id gets a `line-` id, and the old text key is stored.
//! The note is left in place. A second run of the same notes imports nothing.
//! A later edit of a line does not change the stored row.

use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::{TaskImportOutcome, TaskWrite, task_identity_key};

use crate::error::LifeResult;
use crate::store::{LifeService, walk_markdown_notes};
use crate::tasks::{parse_life_task, provenance_json, recurrence_rule};

/// Counts from one import pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskImportReport {
    pub imported: u64,
    pub skipped: u64,
    pub updated: u64,
    pub failed: u64,
}

impl LifeService {
    /// Read the current notes once and store each task line.
    ///
    /// This does not run on daemon startup. Call it only against a database
    /// you mean to fill. It does not write the vault.
    pub fn import_tasks(&self, provenance: &WriteProvenance) -> LifeResult<TaskImportReport> {
        let outbox = self.require_outbox()?;
        let prov = provenance_json(provenance)?;
        let at = UtcStamp::now();
        let mut report = TaskImportReport::default();
        for (path, content) in walk_markdown_notes(self.vault().root(), None) {
            for line in content.lines() {
                let Some(write) = task_write_from_line(&path, line, &prov) else {
                    continue;
                };
                add_outcome(&mut report, outbox.import_task_line(&write, at)?);
            }
        }
        Ok(report)
    }
}

fn add_outcome(report: &mut TaskImportReport, outcome: TaskImportOutcome) {
    match outcome {
        TaskImportOutcome::Imported => report.imported += 1,
        TaskImportOutcome::Skipped => report.skipped += 1,
        TaskImportOutcome::Updated => report.updated += 1,
        TaskImportOutcome::Failed => report.failed += 1,
    }
}

fn task_write_from_line(path: &str, line: &str, provenance: &str) -> Option<TaskWrite> {
    let parsed = parse_life_task(path, line)?;
    let legacy = if parsed.has_stable_id {
        None
    } else {
        task_identity_key(line)
    };
    Some(TaskWrite {
        id: parsed.id,
        text: parsed.text,
        status: parsed.status,
        due_date: parsed.due_date,
        scheduled_date: parsed.scheduled_date,
        done_date: parsed.done_date,
        priority: parsed.priority,
        recurrence: recurrence_rule(line),
        source_note_path: path.to_string(),
        provenance: provenance.to_string(),
        legacy_text_key: legacy,
        has_stable_id: parsed.has_stable_id,
    })
}
