//! Task domain. The row in `liberado.db` is the record.
//!
//! List, create, edit, complete, reopen, snooze, and archive commit one transaction on that file.
//! They do not rewrite a note. Notification Done reuses [`LifeService::complete_task`]
//! through [`LifeService::complete_noted_task`] and also leaves the note in place.
//! A stable id is `lib-` plus eight hex characters.
//! Import keeps a `^lib-` id and assigns `line-` plus eight hex characters when
//! a checkbox has none.

use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::{
    STATUS_ARCHIVED, STATUS_OPEN, TaskComplete, TaskListQuery, TaskRecord, TaskUpdate, TaskWrite,
    line_is_recurring, strip_task_metadata,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{LifeError, LifeResult};
use crate::store::{LifeService, normalize_rel_path, parse_ymd};

#[allow(dead_code)]
const BLOCK_PREFIX: &str = "^lib-";
const ID_PREFIX: &str = "lib-";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LifeTask {
    pub id: String,
    pub has_stable_id: bool,
    pub text: String,
    pub status: String,
    pub note_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    pub recurring: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListTasksQuery {
    /// `"open"` (default), `"done"`, or `"all"`. Archived rows are left out.
    pub status: Option<String>,
    /// Optional vault-relative note path to restrict the scan.
    pub note_path: Option<String>,
    pub limit: Option<usize>,
    /// Rows to skip before the first returned row. Omitted means zero.
    pub offset: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskRequest {
    pub text: String,
    pub due_date: Option<String>,
    pub scheduled_date: Option<String>,
    pub priority: Option<String>,
    pub note_path: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateTaskResponse {
    pub created: bool,
    pub task: LifeTask,
}

/// Edit one stored task. An omitted field stays as it is. A null, or an empty
/// date or priority string, clears that field. Every field omitted fails.
#[derive(Debug, Default, Deserialize)]
pub struct UpdateTaskRequest {
    pub text: Option<String>,
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub due_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub scheduled_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_nullable")]
    pub priority: Option<Option<String>>,
    pub note_path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct UpdateTaskResponse {
    pub task: LifeTask,
}

#[derive(Debug, Default, Deserialize)]
pub struct CompleteTaskRequest {
    pub note_path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CompleteTaskResponse {
    pub id: String,
    pub note_path: String,
    pub already_completed: bool,
    pub recurring: bool,
    pub done_date: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReopenTaskRequest {
    pub note_path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReopenTaskResponse {
    pub id: String,
    pub note_path: String,
    /// True when the task was already open and this call changed nothing.
    pub already_open: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct ArchiveTaskRequest {
    pub note_path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ArchiveTaskResponse {
    pub id: String,
    pub note_path: String,
    /// True when the task was already archived and this call changed nothing.
    pub already_archived: bool,
}

#[derive(Debug, Deserialize)]
pub struct SnoozeTaskRequest {
    pub due_date: String,
    pub note_path: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SnoozeTaskResponse {
    pub id: String,
    pub note_path: String,
    pub due_date: String,
}

impl LifeService {
    pub async fn list_tasks(&self, query: &ListTasksQuery) -> LifeResult<Vec<LifeTask>> {
        let filter = parse_status_filter(query.status.as_deref())?;
        let limit = query.limit.unwrap_or(100).clamp(1, 500);
        let offset = u32::try_from(query.offset.unwrap_or(0)).unwrap_or(u32::MAX);
        let note_path = match normalize_optional_filter(query.note_path.as_deref()) {
            Some(rel) => Some(normalize_rel_path(rel)?),
            None => None,
        };
        let rows = self.require_outbox()?.list_tasks(&TaskListQuery {
            status: status_param(filter),
            note_path: note_path.as_deref(),
            limit: u32::try_from(limit).unwrap_or(500),
            offset,
        })?;
        Ok(rows.into_iter().map(to_life_task).collect())
    }

    pub async fn create_task(
        &self,
        req: &CreateTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<CreateTaskResponse> {
        let write = task_write_from_create(self, req, provenance)?;
        let outbox = self.require_outbox()?;
        let created = outbox.insert_task(&write, UtcStamp::now())?;
        let row = outbox
            .get_task(&write.id)?
            .ok_or_else(|| LifeError::Internal("task insert did not store a row".into()))?;
        Ok(CreateTaskResponse {
            created,
            task: to_life_task(row),
        })
    }

    /// Change editable fields on one stored task and append an edit event.
    ///
    /// An archived or missing task is not found. The call writes the SQLite
    /// row and does not edit the vault.
    pub async fn update_task(
        &self,
        raw_id: &str,
        req: &UpdateTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<UpdateTaskResponse> {
        let update = task_update_from_request(req)?;
        let row = self.active_task(raw_id, req.note_path.as_deref())?;
        let outbox = self.require_outbox()?;
        outbox.update_task(
            &row.id,
            &update,
            UtcStamp::now(),
            &provenance_json(provenance)?,
        )?;
        let saved = outbox
            .get_task(&row.id)?
            .ok_or_else(|| LifeError::Internal("task update did not keep a row".into()))?;
        Ok(UpdateTaskResponse {
            task: to_life_task(saved),
        })
    }

    pub async fn complete_task(
        &self,
        raw_id: &str,
        req: &CompleteTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<CompleteTaskResponse> {
        let row = self.active_task(raw_id, req.note_path.as_deref())?;
        let done_date = self.today_local().to_string();
        let outcome = self.require_outbox()?.complete_task(
            &row.id,
            &done_date,
            UtcStamp::now(),
            &provenance_json(provenance)?,
        )?;
        Ok(complete_response(row, outcome, done_date))
    }

    /// Complete the stored task named by a notification source.
    ///
    /// `note_path` and `text` are the outbox vault source. A match goes through
    /// [`Self::complete_task`], which writes the task row and a completion
    /// event. This does not read or write the note. `Ok(None)` means no row
    /// has that path and text. Two open rows with that text are a conflict.
    pub async fn complete_noted_task(
        &self,
        note_path: &str,
        text: &str,
        provenance: &WriteProvenance,
    ) -> LifeResult<Option<CompleteTaskResponse>> {
        let Some(row) = self.noted_task(note_path, text)? else {
            return Ok(None);
        };
        let response = self
            .complete_task(
                &row.id,
                &CompleteTaskRequest {
                    note_path: Some(row.source_note_path),
                },
                provenance,
            )
            .await?;
        Ok(Some(response))
    }

    /// Clear the completion on a done task and append a void event.
    ///
    /// An open task is left as it is. `already_open` is true in that case.
    /// The call writes the SQLite row and does not edit the vault.
    pub async fn reopen_task(
        &self,
        raw_id: &str,
        req: &ReopenTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<ReopenTaskResponse> {
        let row = self.active_task(raw_id, req.note_path.as_deref())?;
        let reopened = self.require_outbox()?.void_task(
            &row.id,
            UtcStamp::now(),
            &provenance_json(provenance)?,
        )?;
        Ok(ReopenTaskResponse {
            id: row.id,
            note_path: row.source_note_path,
            already_open: !reopened,
        })
    }

    /// Mark a task archived and append an archive event.
    ///
    /// A second call leaves the row as it is. `already_archived` is true in that case.
    /// The call writes the SQLite row and does not edit the vault.
    pub async fn archive_task(
        &self,
        raw_id: &str,
        req: &ArchiveTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<ArchiveTaskResponse> {
        let row = self.resolve_task(raw_id, req.note_path.as_deref())?;
        let archived = self.require_outbox()?.archive_task(
            &row.id,
            UtcStamp::now(),
            &provenance_json(provenance)?,
        )?;
        Ok(ArchiveTaskResponse {
            id: row.id,
            note_path: row.source_note_path,
            already_archived: !archived,
        })
    }

    pub async fn snooze_task(
        &self,
        raw_id: &str,
        req: &SnoozeTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<SnoozeTaskResponse> {
        let due_date = parse_ymd(&req.due_date)?.to_string();
        let row = self.active_task(raw_id, req.note_path.as_deref())?;
        self.require_outbox()?.snooze_task(
            &row.id,
            &due_date,
            UtcStamp::now(),
            &provenance_json(provenance)?,
        )?;
        Ok(SnoozeTaskResponse {
            id: row.id,
            note_path: row.source_note_path,
            due_date,
        })
    }

    fn resolve_task(&self, raw_id: &str, hint_path: Option<&str>) -> LifeResult<TaskRecord> {
        let normalized = normalize_task_id(raw_id)?;
        let hint = match hint_path {
            Some(path) => Some(normalize_rel_path(path)?),
            None => None,
        };
        let outbox = self.require_outbox()?;
        for id in id_candidates(&normalized) {
            let Some(row) = outbox.get_task(&id)? else {
                continue;
            };
            if let Some(path) = hint.as_deref()
                && row.source_note_path != path
            {
                return Err(LifeError::NotFound(format!(
                    "task '{raw_id}' not found in '{path}'"
                )));
            }
            return Ok(row);
        }
        Err(LifeError::NotFound(format!("task '{raw_id}' not found")))
    }

    fn noted_task(&self, note_path: &str, text: &str) -> LifeResult<Option<TaskRecord>> {
        let path = normalize_rel_path(note_path)?;
        let needle = text.trim();
        if needle.is_empty() {
            return Ok(None);
        }
        let rows = self.require_outbox()?.list_tasks(&TaskListQuery {
            status: None,
            note_path: Some(&path),
            limit: 10_000,
            offset: 0,
        })?;
        let hits = rows
            .into_iter()
            .filter(|row| row.text == needle)
            .collect::<Vec<_>>();
        choose_noted_task(hits)
    }

    /// The working set. An archived row is not found, so complete, snooze, and reopen skip it.
    fn active_task(&self, raw_id: &str, hint_path: Option<&str>) -> LifeResult<TaskRecord> {
        let row = self.resolve_task(raw_id, hint_path)?;
        if row.status == STATUS_ARCHIVED {
            return Err(LifeError::NotFound(format!("task '{raw_id}' not found")));
        }
        Ok(row)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusFilter {
    Open,
    Done,
    All,
}

/// Normalize optional string query arguments, treating blank strings and LLM-emitted
/// null-like sentinels (`"None"`, `"null"`) as omitted.
fn normalize_optional_filter(raw: Option<&str>) -> Option<&str> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("null")
    {
        None
    } else {
        Some(trimmed)
    }
}

fn parse_status_filter(raw: Option<&str>) -> LifeResult<StatusFilter> {
    let Some(val) = normalize_optional_filter(raw) else {
        return Ok(StatusFilter::Open);
    };
    match val.to_ascii_lowercase().as_str() {
        "open" => Ok(StatusFilter::Open),
        "done" => Ok(StatusFilter::Done),
        "all" => Ok(StatusFilter::All),
        other => Err(LifeError::BadRequest(format!(
            "invalid task status filter '{other}' (expected open, done, or all)"
        ))),
    }
}

fn choose_noted_task(rows: Vec<TaskRecord>) -> LifeResult<Option<TaskRecord>> {
    let mut open = rows.iter().filter(|row| row.status == STATUS_OPEN);
    if let Some(row) = open.next() {
        if open.next().is_some() {
            return Err(LifeError::Conflict("task line is ambiguous".into()));
        }
        return Ok(Some(row.clone()));
    }
    match rows.len() {
        0 => Ok(None),
        1 => Ok(rows.into_iter().next()),
        _ => Err(LifeError::Conflict("task line is ambiguous".into())),
    }
}

fn status_param(filter: StatusFilter) -> Option<&'static str> {
    match filter {
        StatusFilter::Open => Some("open"),
        StatusFilter::Done => Some("done"),
        StatusFilter::All => None,
    }
}

fn task_write_from_create(
    service: &LifeService,
    req: &CreateTaskRequest,
    provenance: &WriteProvenance,
) -> LifeResult<TaskWrite> {
    let text = sanitize_single_line(&req.text, "task text")?;
    let due_date = optional_ymd(req.due_date.as_deref())?;
    let scheduled_date = optional_ymd(req.scheduled_date.as_deref())?;
    let priority = normalize_priority(req.priority.as_deref())?;
    let note_path = match req.note_path.as_deref() {
        Some(path) => normalize_rel_path(path)?,
        None => normalize_rel_path(&service.config().tasks_inbox)?,
    };
    let stable_id = stable_task_id(&note_path, req.idempotency_key.as_deref());
    Ok(TaskWrite {
        id: format!("{ID_PREFIX}{stable_id}"),
        recurrence: recurrence_rule(&text),
        text,
        status: STATUS_OPEN.to_string(),
        due_date,
        scheduled_date,
        done_date: None,
        priority,
        source_note_path: note_path,
        provenance: provenance_json(provenance)?,
        legacy_text_key: None,
        has_stable_id: true,
    })
}

fn task_update_from_request(req: &UpdateTaskRequest) -> LifeResult<TaskUpdate> {
    let update = TaskUpdate {
        text: match req.text.as_deref() {
            Some(raw) => Some(sanitize_single_line(raw, "task text")?),
            None => None,
        },
        due_date: update_date_field(&req.due_date)?,
        scheduled_date: update_date_field(&req.scheduled_date)?,
        priority: update_priority_field(&req.priority)?,
    };
    if update.text.is_none()
        && update.due_date.is_none()
        && update.scheduled_date.is_none()
        && update.priority.is_none()
    {
        return Err(LifeError::BadRequest(
            "at least one task field is required".into(),
        ));
    }
    Ok(update)
}

fn deserialize_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

fn optional_ymd(raw: Option<&str>) -> LifeResult<Option<String>> {
    raw.map(|value| parse_ymd(value).map(|date| date.to_string()))
        .transpose()
}

fn update_date_field(field: &Option<Option<String>>) -> LifeResult<Option<Option<String>>> {
    match field {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Ok(Some(None))
            } else {
                parse_ymd(trimmed).map(|date| Some(Some(date.to_string())))
            }
        }
    }
}

fn update_priority_field(field: &Option<Option<String>>) -> LifeResult<Option<Option<String>>> {
    match field {
        None => Ok(None),
        Some(None) => Ok(Some(None)),
        Some(Some(value)) => normalize_priority(Some(value)).map(Some),
    }
}

fn to_life_task(row: TaskRecord) -> LifeTask {
    LifeTask {
        id: row.id,
        has_stable_id: row.has_stable_id,
        text: row.text,
        status: row.status,
        note_path: row.source_note_path,
        due_date: row.due_date,
        scheduled_date: row.scheduled_date,
        done_date: row.done_date,
        priority: row.priority,
        recurring: row.recurrence.is_some(),
    }
}

fn complete_response(
    row: TaskRecord,
    outcome: TaskComplete,
    done_date: String,
) -> CompleteTaskResponse {
    CompleteTaskResponse {
        id: row.id,
        note_path: row.source_note_path,
        already_completed: outcome.already_completed,
        recurring: outcome.recurring,
        done_date,
    }
}

fn id_candidates(normalized: &str) -> Vec<String> {
    let mut ids = vec![normalized.to_string()];
    if !normalized.starts_with("lib-") && !normalized.starts_with("line-") {
        ids.push(format!("lib-{normalized}"));
    }
    ids
}

pub(crate) fn provenance_json(provenance: &WriteProvenance) -> LifeResult<String> {
    serde_json::to_string(provenance).map_err(|err| LifeError::Internal(err.to_string()))
}

/// Text after 🔁, cut at the next task marker. `None` when the line does not recur.
pub(crate) fn recurrence_rule(line: &str) -> Option<String> {
    let marker = "🔁";
    let idx = line.find(marker)?;
    let after = line[idx + marker.len()..].trim_start();
    let end = recurrence_end(after);
    Some(after[..end].trim().to_string())
}

fn recurrence_end(after: &str) -> usize {
    let mut end = after.len();
    for marker in ["📅", "⏳", "🛫", "✅", "❌", " #", " ^"] {
        if let Some(idx) = after.find(marker) {
            end = end.min(idx);
        }
    }
    end
}

fn sanitize_single_line(raw: &str, field: &str) -> LifeResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(LifeError::BadRequest(format!("{field} must not be empty")));
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(LifeError::BadRequest(format!(
            "{field} must be a single line"
        )));
    }
    Ok(trimmed.to_string())
}

// Markdown task lines stay until the vault-era consolidation removes them.
// Direct task rows no longer format or parse a line on create.
#[allow(dead_code)]
fn priority_to_emoji(raw: Option<&str>) -> LifeResult<Option<&'static str>> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("normal") => Ok(None),
        Some("highest") => Ok(Some("🔺")),
        Some("high") => Ok(Some("⏫")),
        Some("medium") => Ok(Some("🔼")),
        Some("low") => Ok(Some("🔽")),
        Some("lowest") => Ok(Some("⏬")),
        Some(other) => Err(LifeError::BadRequest(format!(
            "unknown task priority '{other}' (expected highest, high, medium, normal, low, lowest)"
        ))),
    }
}

fn normalize_priority(raw: Option<&str>) -> LifeResult<Option<String>> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let label = value.trim().to_ascii_lowercase();
    match label.as_str() {
        "" | "normal" => Ok(None),
        "highest" | "high" | "medium" | "low" | "lowest" => Ok(Some(label)),
        _ => Err(LifeError::BadRequest(format!(
            "unknown task priority '{label}' (expected highest, high, medium, normal, low, lowest)"
        ))),
    }
}

fn stable_task_id(note_path: &str, idempotency_key: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    match idempotency_key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) => {
            hasher.update(b"liberado-task-v1:");
            hasher.update(note_path.as_bytes());
            hasher.update(b"\0");
            hasher.update(key.as_bytes());
        }
        None => {
            hasher.update(ulid::Ulid::new().to_string().as_bytes());
        }
    }
    let digest = hasher.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

fn normalize_task_id(raw: &str) -> LifeResult<String> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("^lib-")
        .or_else(|| trimmed.strip_prefix("lib-"))
        .unwrap_or(trimmed);
    if stripped.is_empty()
        || stripped.len() > 32
        || !stripped
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(LifeError::BadRequest(format!("invalid task id '{raw}'")));
    }
    Ok(stripped.to_string())
}

#[allow(dead_code)]
fn format_task_line(
    text: &str,
    priority: Option<&str>,
    scheduled: Option<&str>,
    due: Option<&str>,
    block_ref: &str,
) -> String {
    let mut parts = vec![format!("- [ ] {text}")];
    if let Some(p) = priority {
        parts.push(p.to_string());
    }
    if let Some(s) = scheduled {
        parts.push(format!("⏳ {s}"));
    }
    if let Some(d) = due {
        parts.push(format!("📅 {d}"));
    }
    parts.push(block_ref.to_string());
    parts.join(" ")
}

pub(crate) fn parse_life_task(note_path: &str, line: &str) -> Option<LifeTask> {
    let trimmed = line.trim_start();
    let (status, rest) = if let Some(r) = trimmed
        .strip_prefix("- [ ] ")
        .or_else(|| trimmed.strip_prefix("* [ ] "))
        .or_else(|| trimmed.strip_prefix("+ [ ] "))
    {
        ("open", r)
    } else if let Some(r) = trimmed
        .strip_prefix("- [x] ")
        .or_else(|| trimmed.strip_prefix("- [X] "))
        .or_else(|| trimmed.strip_prefix("* [x] "))
        .or_else(|| trimmed.strip_prefix("+ [x] "))
    {
        ("done", r)
    } else {
        return None;
    };

    let text = strip_task_metadata(rest).trim().to_string();
    if text.is_empty() {
        return None;
    }
    let stable = extract_block_id(rest);
    let (id, has_stable_id) = match stable {
        Some(s) => (s, true),
        None => (fallback_task_id(note_path, &text), false),
    };

    Some(LifeTask {
        id,
        has_stable_id,
        text,
        status: status.to_string(),
        note_path: note_path.to_string(),
        due_date: extract_emoji_date(rest, "📅"),
        scheduled_date: extract_emoji_date(rest, "⏳"),
        done_date: extract_emoji_date(rest, "✅"),
        priority: extract_priority(rest),
        recurring: line_is_recurring(rest),
    })
}

fn extract_block_id(body: &str) -> Option<String> {
    let last = body.split_whitespace().last()?;
    last.strip_prefix('^')
        .filter(|id| id.starts_with("lib-"))
        .map(str::to_string)
}

fn fallback_task_id(note_path: &str, text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(note_path.as_bytes());
    hasher.update(b"\n");
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    format!(
        "line-{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

fn extract_emoji_date(body: &str, marker: &str) -> Option<String> {
    let tokens: Vec<&str> = body.split_whitespace().collect();
    let pos = tokens.iter().position(|t| *t == marker)?;
    let raw = *tokens.get(pos + 1)?;
    let date_part = raw.split('T').next().unwrap_or(raw);
    parse_ymd(date_part).ok().map(|d| d.to_string())
}

fn extract_priority(body: &str) -> Option<String> {
    for (emoji, label) in [
        ("🔺", "highest"),
        ("⏫", "high"),
        ("🔼", "medium"),
        ("🔽", "low"),
        ("⏬", "lowest"),
    ] {
        if body.contains(emoji) {
            return Some(label.to_string());
        }
    }
    None
}

#[cfg(test)]
mod filter_tests {
    use super::*;

    #[test]
    fn optional_filter_treats_blank_and_null_sentinels_as_omitted() {
        for raw in [
            None,
            Some(""),
            Some("   "),
            Some("None"),
            Some("none"),
            Some("NULL"),
            Some(" null "),
        ] {
            assert_eq!(normalize_optional_filter(raw), None, "raw={raw:?}");
            assert_eq!(parse_status_filter(raw).unwrap(), StatusFilter::Open);
        }
        assert_eq!(
            normalize_optional_filter(Some(" tasks/inbox.md ")),
            Some("tasks/inbox.md")
        );
        assert_eq!(
            parse_status_filter(Some("Done")).unwrap(),
            StatusFilter::Done
        );
        assert_eq!(parse_status_filter(Some("ALL")).unwrap(), StatusFilter::All);
        assert!(parse_status_filter(Some("bogus")).is_err());
    }
}
