//! Obsidian Tasks domain: list, create, complete, and snooze with stable `^lib-xxxxxxxx` IDs.

use liberado_common::{UtcStamp, WriteProvenance};
use liberado_outbox::{
    liberado_life_completion, line_is_recurring, strip_task_metadata, task_identity_key,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{LifeError, LifeResult};
use crate::store::{CasDecision, LifeService, normalize_rel_path, parse_ymd, walk_markdown_notes};

const BLOCK_PREFIX: &str = "^lib-";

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
    /// `"open"` (default), `"done"`, or `"all"`.
    pub status: Option<String>,
    /// Optional vault-relative note path to restrict the scan.
    pub note_path: Option<String>,
    pub limit: Option<usize>,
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
        let notes = match query.note_path.as_deref() {
            Some(rel) => {
                let norm = normalize_rel_path(rel)?;
                match self.vault().read_optional(&norm).await? {
                    Some(content) => vec![(norm, content)],
                    None => Vec::new(),
                }
            }
            None => walk_markdown_notes(self.vault().root(), None),
        };

        let mut tasks = Vec::new();
        for (rel, content) in notes {
            for line in content.lines() {
                let Some(task) = parse_life_task(&rel, line) else {
                    continue;
                };
                if matches_status(&task, filter) {
                    tasks.push(task);
                }
            }
        }
        tasks.sort_by(|a, b| {
            a.due_date
                .as_deref()
                .unwrap_or("9999-99-99")
                .cmp(b.due_date.as_deref().unwrap_or("9999-99-99"))
                .then_with(|| a.note_path.cmp(&b.note_path))
                .then_with(|| a.text.cmp(&b.text))
        });
        tasks.truncate(limit);
        Ok(tasks)
    }

    pub async fn create_task(
        &self,
        req: &CreateTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<CreateTaskResponse> {
        let text = sanitize_single_line(&req.text, "task text")?;
        if let Some(due) = req.due_date.as_deref() {
            parse_ymd(due)?;
        }
        if let Some(sched) = req.scheduled_date.as_deref() {
            parse_ymd(sched)?;
        }
        let priority_emoji = priority_to_emoji(req.priority.as_deref())?;
        let note_path = match req.note_path.as_deref() {
            Some(p) => normalize_rel_path(p)?,
            None => normalize_rel_path(&self.config().tasks_inbox)?,
        };
        let stable_id = stable_task_id(&note_path, req.idempotency_key.as_deref());
        let block_ref = format!("{BLOCK_PREFIX}{stable_id}");
        let formatted = format_task_line(
            &text,
            priority_emoji,
            req.scheduled_date.as_deref(),
            req.due_date.as_deref(),
            &block_ref,
        );

        let note_for_task = note_path.clone();
        self.update_note_cas(&note_path, provenance, |current| {
            if let Some(existing) = current
                && let Some(found) = find_task_by_block(existing, &note_for_task, &block_ref)
            {
                return Ok(CasDecision::NoChange(CreateTaskResponse {
                    created: false,
                    task: found,
                }));
            }
            let updated = append_task_line(current, &formatted);
            let task = parse_life_task(&note_for_task, &formatted)
                .ok_or_else(|| LifeError::Internal("failed to parse newly created task".into()))?;
            Ok(CasDecision::Write {
                content: updated,
                value: CreateTaskResponse {
                    created: true,
                    task,
                },
            })
        })
        .await
    }

    pub async fn complete_task(
        &self,
        raw_id: &str,
        req: &CompleteTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<CompleteTaskResponse> {
        let id = normalize_task_id(raw_id)?;
        let block_ref = format!("{BLOCK_PREFIX}{id}");
        let note_path = self
            .locate_task_note(&block_ref, req.note_path.as_deref())
            .await?;
        let done_date = self.today_local().to_string();

        let (already_completed, recurring_identity) = self
            .update_note_cas(&note_path, provenance, |current| {
                let content = current.ok_or_else(|| {
                    LifeError::NotFound(format!("task note '{note_path}' not found"))
                })?;
                plan_complete_by_block(content, &block_ref, &done_date)
            })
            .await?;

        let recurring = recurring_identity.is_some();
        if let Some(identity) = recurring_identity {
            let outbox = self.require_outbox()?;
            let row =
                liberado_life_completion(&note_path, &identity, UtcStamp::now(), self.timezone());
            outbox.insert_completion(&row)?;
        }

        Ok(CompleteTaskResponse {
            id: format!("lib-{id}"),
            note_path,
            already_completed,
            recurring,
            done_date,
        })
    }

    pub async fn snooze_task(
        &self,
        raw_id: &str,
        req: &SnoozeTaskRequest,
        provenance: &WriteProvenance,
    ) -> LifeResult<SnoozeTaskResponse> {
        let id = normalize_task_id(raw_id)?;
        let due_date = parse_ymd(&req.due_date)?.to_string();
        let block_ref = format!("{BLOCK_PREFIX}{id}");
        let note_path = self
            .locate_task_note(&block_ref, req.note_path.as_deref())
            .await?;

        self.update_note_cas(&note_path, provenance, |current| {
            let content = current
                .ok_or_else(|| LifeError::NotFound(format!("task note '{note_path}' not found")))?;
            let updated = rewrite_due_date_by_block(content, &block_ref, &due_date)?;
            Ok(CasDecision::Write {
                content: updated,
                value: (),
            })
        })
        .await?;

        Ok(SnoozeTaskResponse {
            id: format!("lib-{id}"),
            note_path,
            due_date,
        })
    }

    async fn locate_task_note(
        &self,
        block_ref: &str,
        hint_path: Option<&str>,
    ) -> LifeResult<String> {
        if let Some(hint) = hint_path {
            let norm = normalize_rel_path(hint)?;
            let content = self
                .vault()
                .read_optional(&norm)
                .await?
                .ok_or_else(|| LifeError::NotFound(format!("note '{norm}' not found")))?;
            if content.lines().any(|line| line_has_block(line, block_ref)) {
                return Ok(norm);
            }
            return Err(LifeError::NotFound(format!(
                "task '{block_ref}' not found in '{norm}'"
            )));
        }
        for (rel, content) in walk_markdown_notes(self.vault().root(), None) {
            if content.lines().any(|line| line_has_block(line, block_ref)) {
                return Ok(rel);
            }
        }
        Err(LifeError::NotFound(format!(
            "task '{block_ref}' not found in vault"
        )))
    }
}

#[derive(Clone, Copy)]
enum StatusFilter {
    Open,
    Done,
    All,
}

fn parse_status_filter(raw: Option<&str>) -> LifeResult<StatusFilter> {
    match raw.map(str::trim) {
        None | Some("") | Some("open") => Ok(StatusFilter::Open),
        Some("done") => Ok(StatusFilter::Done),
        Some("all") => Ok(StatusFilter::All),
        Some(other) => Err(LifeError::BadRequest(format!(
            "invalid task status filter '{other}' (expected open, done, or all)"
        ))),
    }
}

fn matches_status(task: &LifeTask, filter: StatusFilter) -> bool {
    match filter {
        StatusFilter::Open => task.status == "open",
        StatusFilter::Done => task.status == "done",
        StatusFilter::All => true,
    }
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

fn append_task_line(current: Option<&str>, line: &str) -> String {
    match current {
        None => format!("# Tasks\n\n{line}\n"),
        Some("") => format!("{line}\n"),
        Some(existing) if existing.ends_with('\n') => format!("{existing}{line}\n"),
        Some(existing) => format!("{existing}\n{line}\n"),
    }
}

fn find_task_by_block(content: &str, note_path: &str, block_ref: &str) -> Option<LifeTask> {
    content
        .lines()
        .find(|line| line_has_block(line, block_ref))
        .and_then(|line| parse_life_task(note_path, line))
}

fn line_has_block(line: &str, block_ref: &str) -> bool {
    line.split_whitespace().last() == Some(block_ref)
}

fn plan_complete_by_block(
    content: &str,
    block_ref: &str,
    done_date: &str,
) -> LifeResult<CasDecision<(bool, Option<String>)>> {
    let mut found_idx = None;
    let lines: Vec<&str> = content.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        if line_has_block(line, block_ref) {
            found_idx = Some(idx);
            break;
        }
    }
    let idx =
        found_idx.ok_or_else(|| LifeError::Conflict(format!("task '{block_ref}' disappeared")))?;
    let line = lines[idx];
    if line_is_recurring(line) {
        let identity = task_identity_key(line).unwrap_or_else(|| line.trim().to_string());
        return Ok(CasDecision::NoChange((false, Some(identity))));
    }
    if checkbox_is_done(line) {
        return Ok(CasDecision::NoChange((true, None)));
    }
    let updated_line = check_off_line(line, done_date, block_ref)?;
    let mut rebuilt: Vec<String> = lines.into_iter().map(str::to_string).collect();
    rebuilt[idx] = updated_line;
    Ok(CasDecision::Write {
        content: join_lines_preserving_newline(content, &rebuilt),
        value: (false, None),
    })
}

fn rewrite_due_date_by_block(content: &str, block_ref: &str, new_due: &str) -> LifeResult<String> {
    let lines: Vec<&str> = content.lines().collect();
    let idx = lines
        .iter()
        .position(|line| line_has_block(line, block_ref))
        .ok_or_else(|| LifeError::Conflict(format!("task '{block_ref}' disappeared")))?;
    let updated_line = replace_or_insert_due(lines[idx], new_due, block_ref);
    let mut rebuilt: Vec<String> = lines.into_iter().map(str::to_string).collect();
    rebuilt[idx] = updated_line;
    Ok(join_lines_preserving_newline(content, &rebuilt))
}

fn check_off_line(line: &str, done_date: &str, block_ref: &str) -> LifeResult<String> {
    let toggled = line
        .replacen("- [ ] ", "- [x] ", 1)
        .replacen("* [ ] ", "* [x] ", 1)
        .replacen("+ [ ] ", "+ [x] ", 1);
    if toggled == line {
        return Err(LifeError::Conflict(format!(
            "task '{block_ref}' is not an open checkbox line"
        )));
    }
    if toggled.contains("✅") {
        return Ok(toggled);
    }
    Ok(insert_before_block(
        &toggled,
        &format!("✅ {done_date}"),
        block_ref,
    ))
}

fn replace_or_insert_due(line: &str, new_due: &str, block_ref: &str) -> String {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if let Some(pos) = tokens.iter().position(|t| *t == "📅") {
        let mut out: Vec<String> = Vec::with_capacity(tokens.len());
        let mut i = 0;
        while i < tokens.len() {
            if i == pos {
                out.push("📅".into());
                out.push(new_due.into());
                i += if tokens.get(i + 1).is_some() { 2 } else { 1 };
                continue;
            }
            out.push(tokens[i].into());
            i += 1;
        }
        return restore_indent(line, &out.join(" "));
    }
    insert_before_block(line, &format!("📅 {new_due}"), block_ref)
}

fn insert_before_block(line: &str, fragment: &str, block_ref: &str) -> String {
    let Some(pos) = line.rfind(block_ref) else {
        return format!("{line} {fragment}");
    };
    let head = line[..pos].trim_end();
    format!("{head} {fragment} {block_ref}")
}

fn restore_indent(original: &str, body: &str) -> String {
    let indent_len = original.len() - original.trim_start().len();
    format!("{}{body}", &original[..indent_len])
}

fn join_lines_preserving_newline(original: &str, lines: &[String]) -> String {
    let mut joined = lines.join("\n");
    if original.ends_with('\n') || !joined.is_empty() {
        joined.push('\n');
    }
    joined
}

fn checkbox_is_done(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("- [x] ")
        || t.starts_with("- [X] ")
        || t.starts_with("* [x] ")
        || t.starts_with("+ [x] ")
}

fn parse_life_task(note_path: &str, line: &str) -> Option<LifeTask> {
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
