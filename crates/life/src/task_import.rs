//! One-time import of checkbox lines into `liberado.db`.
//!
//! The walk matches the notes `list_tasks` used to read. A `^lib-` id is kept.
//! A line with no block id gets a `line-` id, and the old text key is stored.
//! An imported line then loses the `#task` tag, so the vault tick and the
//! digest do not treat that line as a second record. The rest of the note
//! stays. A second run of the same notes imports nothing.
//!
//! A line whose import fails keeps its `#task` tag and gains `#duplicate`. It
//! failed because a row for that id already exists in another note, so it is a
//! duplicate the reader must still see. The mark goes before the block id, so
//! the id stays the last token and the next run fails the same line again.
//!
//! Only a line whose row holds what the line says loses its tag. A line that
//! appeared in a note after the import read, a line whose row holds older
//! text, and a line an earlier import stored under another id all keep their
//! tag, so a task is never hidden without a row that stands for it.
//!
//! A note the import cannot write does not end the pass. The report counts
//! that note, and a second run retries it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::{Outbox, TaskImportOutcome, TaskRecord, TaskWrite, task_identity_key};

use crate::error::LifeResult;
use crate::store::{CasDecision, LifeService, walk_markdown_notes};
use crate::tasks::{parse_life_task, provenance_json, recurrence_rule};

/// The tag the Obsidian Tasks plugin reads as its global filter.
const TASK_TAG: &str = "#task";

/// The tag that marks a line whose import failed.
const DUPLICATE_TAG: &str = "#duplicate";

/// Counts from one import pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskImportReport {
    pub imported: u64,
    pub skipped: u64,
    pub updated: u64,
    pub failed: u64,
    /// Notes whose tag rewrite failed. A second run retries them.
    pub unwritten: u64,
}

/// The task ids of one note after its import pass.
#[derive(Debug, Default)]
struct NoteImport {
    /// The row each stored id holds, as the import left it.
    stored: BTreeMap<String, TaskRecord>,
    /// The ids whose import failed.
    failed: BTreeSet<String>,
}

impl LifeService {
    /// Read the current notes once, store each task line, and rewrite the
    /// `#task` tags of those notes.
    ///
    /// This does not run on daemon startup. Call it only against a database
    /// you mean to fill. It writes the vault: a task line whose row holds what
    /// the line says loses the tag and keeps the rest of the line, and a
    /// tagged line whose import failed keeps the tag and gains `#duplicate`.
    /// A note without a tagged task line is left alone.
    pub async fn import_tasks(&self, provenance: &WriteProvenance) -> LifeResult<TaskImportReport> {
        let outbox = self.require_outbox()?;
        let prov = provenance_json(provenance)?;
        let at = UtcStamp::now();
        let mut report = TaskImportReport::default();
        for (path, content) in walk_markdown_notes(self.vault().root(), None) {
            let imported = import_note(outbox, &path, &content, &prov, at, &mut report)?;
            // The rows are already committed, so a note the vault refuses must
            // not cost the caller the counts of the pass.
            if let Err(err) = self.rewrite_task_tags(&path, provenance, &imported).await {
                report.unwritten += 1;
                tracing::warn!(note = %path, error = %err, "task import could not rewrite the note");
            }
        }
        Ok(report)
    }

    /// Rewrite the `#task` tags of one note.
    ///
    /// `imported` holds the ids of this note that have a row, and the ids
    /// whose import failed. The note is written with compare-and-swap, so an
    /// edit from Obsidian during the import is not overwritten.
    async fn rewrite_task_tags(
        &self,
        path: &str,
        provenance: &WriteProvenance,
        imported: &NoteImport,
    ) -> LifeResult<()> {
        self.update_note_cas(path, provenance, |current| {
            let Some(content) = current else {
                return Ok(CasDecision::NoChange(()));
            };
            match note_with_task_tags(path, content, imported) {
                Some(updated) => Ok(CasDecision::Write {
                    content: updated,
                    value: (),
                }),
                None => Ok(CasDecision::NoChange(())),
            }
        })
        .await
    }
}

/// Store every task line of one note and collect the rows it used.
///
/// A line whose row holds what the line says is in `stored`. A line whose
/// import failed is in `failed`.
fn import_note(
    outbox: &Outbox,
    path: &str,
    content: &str,
    provenance: &str,
    at: UtcStamp,
    report: &mut TaskImportReport,
) -> LifeResult<NoteImport> {
    let mut imported = NoteImport::default();
    for line in content.lines() {
        let Some(write) = task_write_from_line(path, line, provenance) else {
            continue;
        };
        if an_earlier_row_stands_for(outbox, path, line, &write)? {
            report.skipped += 1;
            continue;
        }
        let outcome = outbox.import_task_line(&write, at)?;
        add_outcome(report, outcome);
        if outcome == TaskImportOutcome::Failed {
            imported.failed.insert(write.id);
            continue;
        }
        // The rewrite compares the line with the row, so it needs the row the
        // import left, not the write it sent.
        if let Some(row) = outbox.get_task(&write.id)? {
            imported.stored.insert(write.id, row);
        }
    }
    Ok(imported)
}

/// Whether an earlier import already holds this line under another id.
///
/// A `#task` that trails the block id hides that id from the parser, so the
/// line then reads as a fallback id. Dropping the tag uncovers the `^lib-` id,
/// and a database an earlier import filled would gain a second row for one
/// line. The line keeps its tag and its row.
fn an_earlier_row_stands_for(
    outbox: &Outbox,
    path: &str,
    line: &str,
    write: &TaskWrite,
) -> LifeResult<bool> {
    let Some(before) = parse_life_task(path, line) else {
        return Ok(false);
    };
    if before.id == write.id {
        return Ok(false);
    }
    Ok(outbox.get_task(&before.id)?.is_some())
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
    let line = effective_line(path, line);
    let parsed = parse_life_task(path, &line)?;
    let legacy = if parsed.has_stable_id {
        None
    } else {
        task_identity_key(&line)
    };
    Some(TaskWrite {
        id: parsed.id,
        text: parsed.text,
        status: parsed.status,
        due_date: parsed.due_date,
        scheduled_date: parsed.scheduled_date,
        done_date: parsed.done_date,
        priority: parsed.priority,
        recurrence: recurrence_rule(&line),
        source_note_path: path.to_string(),
        provenance: provenance.to_string(),
        legacy_text_key: legacy,
        has_stable_id: parsed.has_stable_id,
    })
}

/// The line as it stands after the import drops the `#task` tag.
///
/// The stored row must match the line the note holds after the import, so a
/// second import finds the same row. A line whose body is only the tag keeps
/// its tag: there is no task left to describe.
fn effective_line<'a>(path: &str, line: &'a str) -> Cow<'a, str> {
    match strip_task_tag(line) {
        Some(stripped) if parse_life_task(path, &stripped).is_some() => Cow::Owned(stripped),
        _ => Cow::Borrowed(line),
    }
}

/// Drop every `#task` tag from a line and keep the rest of the line.
///
/// The tag is matched the way the Tasks plugin matches its global filter: a
/// whitespace-delimited token, matched case-insensitively. `#tasks` and
/// `#task/sub` are other tags and stay. Each tag goes with one space beside
/// it, so the rest of the line is untouched.
fn strip_task_tag(line: &str) -> Option<String> {
    let cuts = tag_cuts(line);
    if cuts.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(line.len());
    let mut cursor = 0;
    for (from, to) in cuts {
        // Two tags side by side both claim the space between them, so the
        // ranges overlap. A cut starts where the last one ended, so the slice
        // never runs backwards.
        let from = from.max(cursor);
        let to = to.max(cursor);
        out.push_str(&line[cursor..from]);
        cursor = to;
    }
    out.push_str(&line[cursor..]);
    Some(out)
}

/// The byte ranges to cut for the `#task` tags of a line.
///
/// Each range holds the tag and one space beside it.
fn tag_cuts(line: &str) -> Vec<(usize, usize)> {
    tokens(line)
        .filter(|(_, _, token)| token.eq_ignore_ascii_case(TASK_TAG))
        .map(|(start, end, _)| tag_cut(line, start, end))
        .collect()
}

/// Every whitespace-delimited token of a line, as its byte range and text.
///
/// The range of the first token starts after the leading whitespace, so a
/// nested task line keeps its indent.
fn tokens(line: &str) -> impl Iterator<Item = (usize, usize, &str)> + '_ {
    let mut offset = line.len() - line.trim_start().len();
    line.split_whitespace().map(move |token| {
        let start = offset;
        let end = start + token.len();
        offset = end + (line[end..].len() - line[end..].trim_start().len());
        (start, end, token)
    })
}

/// The bytes to cut for the tag: the tag itself and one space beside it.
fn tag_cut(line: &str, start: usize, end: usize) -> (usize, usize) {
    if let Some((space, ch)) = line[..start].char_indices().next_back()
        && ch.is_whitespace()
    {
        return (space, end);
    }
    if let Some((offset, ch)) = line[end..]
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
    {
        return (start, end + offset + ch.len_utf8());
    }
    (start, end)
}

/// Whether the line holds `tag` as its own whitespace-delimited token.
fn has_token(line: &str, tag: &str) -> bool {
    tokens(line).any(|(_, _, token)| token.eq_ignore_ascii_case(tag))
}

/// The byte offset of the block id token, the token `extract_block_id` reads.
///
/// The last token that starts with `^lib-` wins, so a mark inserted before it
/// leaves the id where the parser looks for it.
fn block_id_token_start(line: &str) -> Option<usize> {
    tokens(line)
        .filter(|(_, _, token)| {
            token
                .strip_prefix('^')
                .is_some_and(|id| id.starts_with("lib-"))
        })
        .map(|(start, _, _)| start)
        .last()
}

/// The note with its `#task` tags rewritten.
///
/// `None` when no line changes, so the caller writes nothing.
fn note_with_task_tags(path: &str, content: &str, imported: &NoteImport) -> Option<String> {
    let mut out = String::with_capacity(content.len());
    let mut changed = false;
    for chunk in content.split_inclusive('\n') {
        let (body, ending) = split_line_ending(chunk);
        match rewritten_line(path, body, imported) {
            Some(line) => {
                out.push_str(&line);
                out.push_str(ending);
                changed = true;
            }
            None => out.push_str(chunk),
        }
    }
    changed.then_some(out)
}

/// A line whose row holds what the line says loses its tag. A tagged line
/// whose import failed keeps the tag and is marked. Any other line is left
/// alone.
fn rewritten_line(path: &str, line: &str, imported: &NoteImport) -> Option<String> {
    // The provenance is not part of the comparison, so the rewrite passes an
    // empty one.
    let write = task_write_from_line(path, line, "")?;
    if let Some(row) = imported.stored.get(&write.id) {
        if !row_holds(row, &write) {
            return None;
        }
        return task_line_without_tag(path, line);
    }
    if imported.failed.contains(&write.id) && has_token(line, TASK_TAG) {
        return marked_duplicate(line);
    }
    None
}

/// Whether the row holds the fields of this line.
///
/// The import never changes a stored row, so a row that differs from its line
/// stands for older text, and that line keeps its tag. These are the fields
/// `import_task_line` compares when it decides that a row is current.
fn row_holds(row: &TaskRecord, write: &TaskWrite) -> bool {
    row.text == write.text
        && row.status == write.status
        && row.due_date == write.due_date
        && row.scheduled_date == write.scheduled_date
        && row.done_date == write.done_date
        && row.priority == write.priority
        && row.recurrence == write.recurrence
}

/// Add `#duplicate` to a line, before the block id when the line has one.
///
/// The block id must stay the last token, because that is the token
/// `extract_block_id` reads. A line that already carries the mark is left
/// alone, so a second run does not add a second mark.
fn marked_duplicate(line: &str) -> Option<String> {
    if has_token(line, DUPLICATE_TAG) {
        return None;
    }
    let mut out = String::with_capacity(line.len() + DUPLICATE_TAG.len() + 1);
    match block_id_token_start(line) {
        Some(at) => {
            out.push_str(&line[..at]);
            if !line[..at].ends_with(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(DUPLICATE_TAG);
            out.push(' ');
            out.push_str(&line[at..]);
        }
        None => {
            out.push_str(line);
            if !line.ends_with(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(DUPLICATE_TAG);
        }
    }
    Some(out)
}

/// The task line without its `#task` tag.
///
/// `None` when the line has no tag, when the line is not a task, or when the
/// tag is all the line says.
fn task_line_without_tag(path: &str, line: &str) -> Option<String> {
    let stripped = strip_task_tag(line)?;
    parse_life_task(path, &stripped)
        .is_some()
        .then_some(stripped)
}

/// The line and the line ending that ends it.
fn split_line_ending(chunk: &str) -> (&str, &str) {
    if let Some(body) = chunk.strip_suffix("\r\n") {
        (body, "\r\n")
    } else if let Some(body) = chunk.strip_suffix('\n') {
        (body, "\n")
    } else {
        (chunk, "")
    }
}

#[cfg(test)]
#[path = "task_import_tests.rs"]
mod task_import_tests;
