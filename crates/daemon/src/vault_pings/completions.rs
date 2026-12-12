//! Task-completion detector for the vault reminder tick.
//!
//! The tick already walks every note. When `[vault_reminders] completions` is
//! on, this pass counts every task the Obsidian Tasks global filter accepts
//! and writes one log row per real checkoff. The first sighting of a note only
//! seeds the snapshot. Unchanged notes are skipped by content hash.
//!
//! A line the task import took is counted too: the import drops the `#task`
//! tag from that line, so the global filter alone would not see it. The row
//! in `liberado.db` says the line is a task; the line itself says whether it
//! is open.
//!
//! A pass that cannot read the task rows applies no note. This pass keeps a
//! fingerprint and a snapshot per note, so a pass that ran on no rows would
//! store both, and the next tick would then skip the note as unchanged. A
//! checkoff made while the read failed would never reach the log.
//!
//! The log is not the task record. This pass does not write `tasks` or
//! `task_events`. An edit in Obsidian does not change a task row.

use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use turbovault_core::{TaskItem, TaskStatus};

use liberado_common::UtcStamp;

use liberado_outbox::{
    CompletionDraft, Outbox, SnapshotChange, TaskCounts, VoidDraft, content_fingerprint,
    diff_snapshot, task_identity_key,
};

use super::date::date_from_display;
use super::local_time::{parse_zone, resolve_local};
use super::task_rows::{NoteTasks, TaskRows, TaskState};
use super::tasks::{load_tasks_config, parse_tasks_for_jobs, source_line};
use super::tick::ReminderTick;
use super::walk::markdown_notes;

#[derive(Default)]
struct Observation {
    open: i64,
    closed: i64,
    hint_text: Option<String>,
    done_date: Option<Date>,
}

/// Record checkoffs for this tick. A disabled switch, or a missing log flag, writes nothing.
pub(crate) fn record_task_completions(
    root: &Path,
    tick: &ReminderTick,
    outbox: &Outbox,
) -> Result<(), liberado_outbox::Error> {
    if !logging_enabled(&tick.settings) {
        return Ok(());
    }
    record_with_rows(root, tick, outbox, TaskRows::read(Some(outbox), root))
}

/// The pass itself, with the rows the caller read.
///
/// A read that fails ends the pass before it writes. The other two surfaces
/// fall back to the vault walk when the read fails, because they hold no state
/// that a pass on no rows would advance. This one does: it stores the
/// fingerprint of the text it applied and the counts it saw then, and the next
/// tick skips a note whose fingerprint has not moved. A checkoff made while the
/// read failed would be lost for good. The pass therefore applies no note and
/// says so, and the next tick reads the rows again.
fn record_with_rows(
    root: &Path,
    tick: &ReminderTick,
    outbox: &Outbox,
    rows: Result<TaskRows, liberado_outbox::Error>,
) -> Result<(), liberado_outbox::Error> {
    let rows = match rows {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "the task row read failed, so this completion pass applied no note and the next tick reads the rows again"
            );
            return Ok(());
        }
    };
    let config = load_tasks_config(root);
    let detected = detected_utc(&tick.zone, tick.now);
    for (path, text) in markdown_notes(root) {
        let note = NoteTasks::new(&config, &rows, &path);
        record_note(outbox, &text, &note, detected, &tick.zone)?;
    }
    Ok(())
}

fn logging_enabled(settings: &liberado_config::VaultRemindersConfig) -> bool {
    settings.enabled && settings.completions
}

fn record_note(
    outbox: &Outbox,
    text: &str,
    note: &NoteTasks,
    detected_at: UtcStamp,
    zone: &str,
) -> Result<(), liberado_outbox::Error> {
    let path = note.path();
    let fingerprint = content_fingerprint(text);
    if outbox.same_fingerprint(path, &fingerprint)? {
        return Ok(());
    }
    let observed = observe_note(text, note);
    let now = counts_of(&observed);
    let prev = outbox.snapshot_counts(path)?;
    let changes = diff_snapshot(&prev, &now);
    let (completions, voids) = drafts(&observed, &changes);
    outbox.apply_completion_note(&liberado_outbox::NoteApply {
        path,
        fingerprint: &fingerprint,
        counts: &now,
        completions: &completions,
        voids: &voids,
        detected_at,
        zone,
    })
}

fn observe_note(text: &str, note: &NoteTasks) -> BTreeMap<String, Observation> {
    let mut counts = BTreeMap::new();
    for task in parse_tasks_for_jobs(text) {
        let line = source_line(text, task.position.line);
        if note.state(line, &task) == TaskState::NotATask {
            continue;
        }
        note_task(&mut counts, text, &task);
    }
    counts
}

fn note_task(counts: &mut BTreeMap<String, Observation>, text: &str, task: &TaskItem) {
    if task.status == TaskStatus::Cancelled {
        return;
    }
    let Some(key) = identity_for(text, task) else {
        return;
    };
    let entry = counts.entry(key).or_default();
    if task.status.is_open() {
        entry.open += 1;
        return;
    }
    if task.status.is_completed() {
        remember_closed(entry, task);
    }
}

fn remember_closed(entry: &mut Observation, task: &TaskItem) {
    entry.closed += 1;
    if entry.hint_text.is_none() {
        let text = task.content.trim();
        if !text.is_empty() {
            entry.hint_text = Some(text.to_string());
        }
    }
    entry.done_date = latest_date(
        entry.done_date,
        task.done_date.as_ref().and_then(date_from_display),
    );
}

fn latest_date(current: Option<Date>, next: Option<Date>) -> Option<Date> {
    match (current, next) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (None, next) => next,
        (current, None) => current,
    }
}

fn identity_for(text: &str, task: &TaskItem) -> Option<String> {
    let line = source_line(text, task.position.line);
    if let Some(key) = task_identity_key(line) {
        return Some(key);
    }
    let collapsed = liberado_outbox::collapse_whitespace(task.content.trim());
    if collapsed.is_empty() {
        None
    } else {
        Some(collapsed)
    }
}

fn counts_of(observed: &BTreeMap<String, Observation>) -> BTreeMap<String, TaskCounts> {
    observed
        .iter()
        .map(|(key, row)| {
            (
                key.clone(),
                TaskCounts {
                    open: row.open,
                    closed: row.closed,
                },
            )
        })
        .collect()
}

fn drafts(
    observed: &BTreeMap<String, Observation>,
    changes: &[SnapshotChange],
) -> (Vec<CompletionDraft>, Vec<VoidDraft>) {
    let mut completions = Vec::new();
    let mut voids = Vec::new();
    for change in changes {
        match change {
            SnapshotChange::Completed {
                task_text,
                count,
                prior_closed,
            } => completions.push(completion_draft(observed, task_text, *count, *prior_closed)),
            SnapshotChange::Voided { task_text, count } => voids.push(VoidDraft {
                task_text: task_text.clone(),
                count: *count,
            }),
        }
    }
    (completions, voids)
}

fn completion_draft(
    observed: &BTreeMap<String, Observation>,
    task_text: &str,
    count: u32,
    prior_closed: i64,
) -> CompletionDraft {
    let row = observed.get(task_text);
    CompletionDraft {
        task_text: task_text.to_string(),
        count,
        prior_closed,
        hint_text: row.and_then(|item| item.hint_text.clone()),
        done_date: row.and_then(|item| item.done_date),
    }
}

fn detected_utc(zone: &str, local: DateTime) -> UtcStamp {
    let tz = parse_zone(zone);
    resolve_local(&tz, local).unwrap_or_else(|| shifted_utc(&tz, local))
}

fn shifted_utc(zone: &TimeZone, local: DateTime) -> UtcStamp {
    let shifted = local
        .checked_add(SignedDuration::from_hours(1))
        .unwrap_or(local);
    resolve_local(zone, shifted).unwrap_or_else(|| civil_as_utc(local))
}

fn civil_as_utc(local: DateTime) -> UtcStamp {
    local
        .to_zoned(TimeZone::UTC)
        .map(|zoned| UtcStamp::from(zoned.timestamp()))
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "completions_tests.rs"]
mod completions_tests;
