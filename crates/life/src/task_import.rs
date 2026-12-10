//! One-time import of checkbox lines into `liberado.db`.
//!
//! The walk matches the notes `list_tasks` used to read. A `^lib-` id is kept.
//! A line with no block id gets a `line-` id, and the old text key is stored.
//! Each stored line loses a whole `#task` token. The rest of the note stays.
//! A line that fails import keeps the token. A second run of the same notes
//! imports nothing.

use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::{Outbox, TaskImportOutcome, TaskWrite, task_identity_key};

use crate::error::LifeResult;
use crate::store::{CasDecision, LifeService, walk_markdown_notes};
use crate::tasks::{parse_life_task, provenance_json, recurrence_rule};

/// Counts from one import pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskImportReport {
    pub imported: u64,
    pub skipped: u64,
    pub updated: u64,
    pub failed: u64,
}

struct PlannedNote {
    content: String,
    report: TaskImportReport,
}

impl LifeService {
    /// Read the current notes once and store each task line.
    ///
    /// This does not run on daemon startup. Call it only against a database
    /// you mean to fill. A stored line loses a whole `#task` token. The rest
    /// of that note stays, and a failed line keeps its token.
    pub async fn import_tasks(&self, provenance: &WriteProvenance) -> LifeResult<TaskImportReport> {
        let mut report = TaskImportReport::default();
        let notes = walk_markdown_notes(self.vault().root(), None);
        for (path, _) in notes {
            let note_report = self
                .update_note_cas(&path, provenance, |current| {
                    let planned = self.plan_note(&path, current.unwrap_or(""), provenance)?;
                    if planned.content == current.unwrap_or("") {
                        Ok(CasDecision::NoChange(planned.report))
                    } else {
                        Ok(CasDecision::Write {
                            content: planned.content,
                            value: planned.report,
                        })
                    }
                })
                .await?;
            add_report(&mut report, note_report);
        }
        Ok(report)
    }

    fn plan_note(
        &self,
        path: &str,
        content: &str,
        provenance: &WriteProvenance,
    ) -> LifeResult<PlannedNote> {
        let outbox = self.require_outbox()?;
        let prov = provenance_json(provenance)?;
        let at = UtcStamp::now();
        let mut report = TaskImportReport::default();
        let mut rewritten = String::with_capacity(content.len());
        for (line, ending) in split_keep_ends(content) {
            let stored = import_line(outbox, path, line, &prov, at, &mut report)?;
            rewritten.push_str(&stored);
            rewritten.push_str(ending);
        }
        Ok(PlannedNote {
            content: rewritten,
            report,
        })
    }
}

fn add_report(total: &mut TaskImportReport, note: TaskImportReport) {
    total.imported += note.imported;
    total.skipped += note.skipped;
    total.updated += note.updated;
    total.failed += note.failed;
}

fn add_outcome(report: &mut TaskImportReport, outcome: TaskImportOutcome) {
    match outcome {
        TaskImportOutcome::Imported => report.imported += 1,
        TaskImportOutcome::Skipped => report.skipped += 1,
        TaskImportOutcome::Updated => report.updated += 1,
        TaskImportOutcome::Failed => report.failed += 1,
    }
}

fn import_line(
    outbox: &Outbox,
    path: &str,
    line: &str,
    provenance: &str,
    at: UtcStamp,
    report: &mut TaskImportReport,
) -> LifeResult<String> {
    let Some(write) = task_write_from_line(path, line, provenance) else {
        return Ok(line.to_string());
    };
    let outcome = outbox.import_task_line(&write, at)?;
    add_outcome(report, outcome);
    if !stored(&outcome) {
        return Ok(line.to_string());
    }
    let stripped = strip_task_tag_tokens(line);
    if stripped == line {
        return Ok(stripped);
    }
    if keep_lookup(&write, path, &stripped, provenance)
        && !retarget(outbox, &write, path, &stripped, provenance, at)?
    {
        return Ok(line.to_string());
    }
    Ok(stripped)
}

fn stored(outcome: &TaskImportOutcome) -> bool {
    matches!(
        outcome,
        TaskImportOutcome::Imported | TaskImportOutcome::Updated | TaskImportOutcome::Skipped
    )
}

/// True when the stripped line would no longer find the stored row by its text key.
fn keep_lookup(write: &TaskWrite, path: &str, stripped: &str, provenance: &str) -> bool {
    if write.has_stable_id {
        return false;
    }
    let Some(next) = task_write_from_line(path, stripped, provenance) else {
        return false;
    };
    write.legacy_text_key != next.legacy_text_key && next.legacy_text_key.is_some()
}

fn retarget(
    outbox: &Outbox,
    write: &TaskWrite,
    path: &str,
    stripped: &str,
    provenance: &str,
    at: UtcStamp,
) -> LifeResult<bool> {
    let Some(next) = task_write_from_line(path, stripped, provenance) else {
        return Ok(true);
    };
    let Some(key) = next.legacy_text_key.as_deref() else {
        return Ok(true);
    };
    Ok(outbox.retarget_legacy_text_key(&write.id, key, at)?)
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

/// Drop whitespace-delimited `#task` tokens. `#taskforce`, `#tasks`, and `#task/sub` stay.
///
/// The match is case-insensitive, which is the same token the task digest accepts.
fn strip_task_tag_tokens(line: &str) -> String {
    let mut result = line.to_string();
    while let Some(start) = find_task_tag(&result) {
        let end = start + TASK_TAG.len();
        let drop_before = start > 0 && result.as_bytes()[start - 1] == b' ';
        let drop_after = end < result.len() && result.as_bytes()[end] == b' ';
        let from = if drop_before { start - 1 } else { start };
        let to = if drop_before || !drop_after {
            end
        } else {
            end + 1
        };
        result.replace_range(from..to, "");
    }
    result
}

const TASK_TAG: &str = "#task";

fn find_task_tag(line: &str) -> Option<usize> {
    let lower = line.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(TASK_TAG) {
        let start = from + rel;
        let end = start + TASK_TAG.len();
        let before_ok = start == 0 || line.as_bytes()[start - 1].is_ascii_whitespace();
        let after_ok = end == line.len() || line.as_bytes()[end].is_ascii_whitespace();
        if before_ok && after_ok {
            return Some(start);
        }
        from = start + 1;
    }
    None
}

/// Split `content` into `(line, ending)` pairs. The ending is `\n`, `\r\n`, `\r`, or empty.
fn split_keep_ends(content: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = content;
    if content.is_empty() {
        return out;
    }
    loop {
        if let Some(index) = rest.find('\n') {
            let raw = &rest[..index];
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            let ending = if line.len() == raw.len() {
                "\n"
            } else {
                "\r\n"
            };
            out.push((line, ending));
            rest = &rest[index + 1..];
            if rest.is_empty() {
                break;
            }
        } else {
            let line = rest.strip_suffix('\r').unwrap_or(rest);
            let ending = if line.len() == rest.len() { "" } else { "\r" };
            out.push((line, ending));
            break;
        }
    }
    out
}
