//! Open-task digest read from vault notes.
//!
//! This is a view of Markdown lines for reminder copy. It is not the task
//! record. Task rows live in `liberado.db`. A checkbox edit does not change
//! those rows.
//!
//! A line the task import took is read from its row: the import drops the
//! `#task` tag from that line, so the global filter alone would not see it.
//! The note still holds the schedule, because a row has no time of day.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use jiff::civil::{Date, Time};

use super::date::{date_from_display, format_hhmm, parse_ymd, time_hms};
use super::task_rows::{NoteTasks, TaskRows, TaskState};
use super::task_tree::{TaskRef, TaskTree, build_task_tree};
use super::walk::markdown_notes;
use turbovault_core::{TaskItem, TaskPriority, TaskStatus};
use turbovault_parser::parse_tasks;
use turbovault_plugin_tasks::TasksConfig;

const OBSIDIAN_TASKS_DATA_PATH: &str = ".obsidian/plugins/obsidian-tasks-plugin/data.json";

/// How many characters of an ancestor text the `under:` hint keeps.
const ANCESTOR_TEXT_LIMIT: usize = 40;

/// How many characters the whole `under:` hint keeps.
const ANCESTOR_HINT_LIMIT: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenTask {
    pub(crate) priority: u8,
    pub(crate) due: Option<Date>,
    pub(crate) due_at: Option<Time>,
    pub(crate) scheduled: Option<Date>,
    pub(crate) scheduled_at: Option<Time>,
    pub(crate) start: Option<Date>,
    pub(crate) recurrence: Option<String>,
    pub(crate) in_progress: bool,
    pub(crate) text: String,
    pub(crate) path: String,
    /// The line the task is on, counted from 1.
    pub(crate) line: usize,
    /// The closest task that holds this one.
    ///
    /// A parent that is done is still the parent of an open child.
    pub(crate) parent: Option<TaskRef>,
    /// The tasks that hold this one, outermost first.
    pub(crate) ancestors: Vec<TaskRef>,
    /// The open tasks directly inside this one.
    pub(crate) children: Vec<TaskRef>,
    /// The number of open tasks inside this one, at any depth.
    pub(crate) subtasks: usize,
}

pub(crate) fn task_ping_message(root: &Path, rows: &TaskRows, limit: u32, today: Date) -> String {
    let config = load_tasks_config(root);
    let mut tasks = Vec::new();
    for (rel, text) in markdown_notes(root) {
        let note = NoteTasks::new(&config, rows, &rel);
        tasks.extend(collect_tasks(&text, today, &note));
    }
    tasks.sort_by(task_rank);
    render_tasks(&tasks, limit, today)
}

/// The open tasks of one note, with the hierarchy of that note.
///
/// The list is the one the digest reads: an open task carries the task that
/// holds it, the tasks that hold it, and the open tasks it holds.
pub(crate) fn collect_tasks(text: &str, today: Date, note: &NoteTasks) -> Vec<OpenTask> {
    let parsed = parse_tasks_for_jobs(text);
    let mut open = Vec::new();
    for task in &parsed {
        if let Some(open_task) = open_task_from_parsed(today, note, text, task) {
            open.push(open_task);
        }
    }
    let tree = build_task_tree(text, &parsed, note);
    let listed: HashSet<usize> = open.iter().map(|task| task.line).collect();
    for task in &mut open {
        add_hierarchy(task, &tree, &listed);
    }
    open
}

pub(super) fn load_tasks_config(root: &Path) -> TasksConfig {
    let path = root.join(OBSIDIAN_TASKS_DATA_PATH);
    let Ok(bytes) = fs::read(path) else {
        return TasksConfig::default();
    };
    TasksConfig::from_obsidian_data(&bytes).unwrap_or_default()
}

pub(super) fn parse_tasks_for_jobs(text: &str) -> Vec<TaskItem> {
    let normalized = normalize_task_lines_for_parser(text);
    parse_tasks(&normalized)
}

/// The source line of a task, counted from 1.
///
/// The parser reports the line a task is on. That line holds the text of the
/// task, its markers and the block id the import kept.
pub(super) fn source_line(text: &str, line_number: usize) -> &str {
    if line_number == 0 {
        return "";
    }
    text.lines().nth(line_number - 1).unwrap_or("")
}

/// Rewrite the task lines the parser cannot read as they are.
///
/// TurboVault's parser reads a time of day as its own token, so
/// `📅 2026-09-28 14:00` and `📅 2026-09-28 🕘 14:00` both parse. Two shapes
/// need a rewrite: an ISO date-time is one token
/// (`📅 2026-09-28T14:00`), and a time with seconds leaves `:30` behind, which
/// makes the whole trailing metadata section impure
/// (`📅 2026-09-28 14:00:30`).
fn normalize_task_lines_for_parser(text: &str) -> String {
    text.lines()
        .map(|line| {
            if is_task_line(line.trim_start()) {
                normalize_task_line_for_parser(line)
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_task_line_for_parser(line: &str) -> String {
    let mut out = Vec::new();
    let parts: Vec<&str> = line.split_whitespace().collect();
    let mut index = 0;
    while index < parts.len() {
        let token = parts[index];
        out.push(token.to_string());
        index += 1;
        if !is_date_marker(token) {
            continue;
        }
        let Some(date) = parts
            .get(index)
            .copied()
            .filter(|token| parse_ymd(token).is_some())
        else {
            continue;
        };
        match split_iso_datetime(date) {
            Some((date, time)) => {
                out.push(date);
                if takes_a_time(token) {
                    out.push(time);
                }
                index += 1;
            }
            None => {
                out.push(date.to_string());
                index += 1;
                if let Some(clock) = parts.get(index).and_then(|token| parse_clock(token)) {
                    if takes_a_time(token) {
                        out.push(format_hhmm(clock));
                    }
                    index += 1;
                }
            }
        }
    }
    out.join(" ")
}

fn is_date_marker(token: &str) -> bool {
    matches!(token, "📅" | "⏳" | "🛫" | "✅" | "❌" | "➕")
}

/// Whether a date marker can carry a time of day.
///
/// TurboVault attaches a time to a due, scheduled or start date. A done,
/// cancelled or created marker has no time field: the time beside it is a
/// metadata item of its own, and it makes the trailing metadata section
/// impure, so the time is dropped there.
fn takes_a_time(token: &str) -> bool {
    matches!(token, "📅" | "⏳" | "🛫")
}

/// Split an ISO date-time (`2026-09-28T14:00`) into a date and a time.
///
/// The parser reads a time of day as its own token, so the ISO spelling has
/// to be split before the parser sees it. Seconds are dropped.
fn split_iso_datetime(token: &str) -> Option<(String, String)> {
    let (date, time) = token.split_once('T')?;
    parse_ymd(date)?;
    let clock = parse_clock(time)?;
    Some((date.to_string(), format_hhmm(clock)))
}

fn is_task_line(line: &str) -> bool {
    line.starts_with("- [")
        || line.starts_with("* [")
        || line.starts_with("+ [")
        || starts_with_ordered_task(line)
}

fn starts_with_ordered_task(line: &str) -> bool {
    let mut chars = line.chars().peekable();
    let mut saw_digit = false;
    while matches!(chars.peek(), Some(ch) if ch.is_ascii_digit()) {
        saw_digit = true;
        chars.next();
    }
    if !saw_digit {
        return false;
    }
    matches!(chars.next(), Some('.') | Some(')'))
        && matches!(chars.next(), Some(' '))
        && matches!(chars.next(), Some('['))
}

fn task_priority(priority: TaskPriority) -> u8 {
    const PRIORITY_ORDER: [TaskPriority; 6] = [
        TaskPriority::Lowest,
        TaskPriority::Low,
        TaskPriority::Normal,
        TaskPriority::Medium,
        TaskPriority::High,
        TaskPriority::Highest,
    ];
    PRIORITY_ORDER
        .iter()
        .position(|candidate| *candidate == priority)
        .unwrap_or(2) as u8
}

fn open_task_from_parsed(
    today: Date,
    note: &NoteTasks,
    text: &str,
    task: &TaskItem,
) -> Option<OpenTask> {
    let line = source_line(text, task.position.line);
    if note.state(line, task) != TaskState::Open {
        return None;
    }
    let text = note.display_text(task);
    if text.trim().is_empty() {
        return None;
    }
    let start = task.start_date.as_ref().and_then(date_from_display);
    if matches!(start, Some(date) if date > today) {
        return None;
    }
    Some(OpenTask {
        priority: task_priority(task.priority),
        due: task.due_date.as_ref().and_then(date_from_display),
        due_at: task_time(task.due_time.as_deref()),
        scheduled: task.scheduled_date.as_ref().and_then(date_from_display),
        scheduled_at: task_time(task.scheduled_time.as_deref()),
        start,
        recurrence: task.recurrence.clone(),
        in_progress: task.status == TaskStatus::InProgress,
        text,
        path: note.path().to_string(),
        line: task.position.line,
        parent: None,
        ancestors: Vec::new(),
        children: Vec::new(),
        subtasks: 0,
    })
}

/// Add the hierarchy of a note to one open task.
///
/// The parent and the ancestors come from the list structure of the note.
/// The children are the open tasks directly inside this one; a child that is
/// done is not a task to work on, so it is not one.
fn add_hierarchy(task: &mut OpenTask, tree: &TaskTree, listed: &HashSet<usize>) {
    let Some(index) = tree.index_at_line(task.line) else {
        return;
    };
    let path = task.path.clone();
    let node = tree.node(index);
    task.parent = node.parent.map(|parent| task_ref(tree, parent, &path));
    task.ancestors = node
        .ancestors
        .iter()
        .map(|ancestor| task_ref(tree, *ancestor, &path))
        .collect();
    task.children = node
        .children
        .iter()
        .filter(|child| listed.contains(&tree.node(**child).line))
        .map(|child| task_ref(tree, *child, &path))
        .collect();
    task.subtasks = tree.listed_descendant_count(index, listed);
}

/// The reference the digest shows for another task of the same note.
fn task_ref(tree: &TaskTree, index: usize, path: &str) -> TaskRef {
    let node = tree.node(index);
    TaskRef {
        line: node.line,
        path: path.to_string(),
        text: node.text.clone(),
    }
}

/// The time of day TurboVault found for a date.
///
/// TurboVault reports it as `HH:MM` and leaves it empty when the task has no
/// time.
fn task_time(value: Option<&str>) -> Option<Time> {
    value.and_then(parse_clock)
}

fn parse_clock(value: &str) -> Option<Time> {
    let (hour, rest) = value.split_once(':')?;
    if hour.is_empty() || hour.len() > 2 || rest.len() < 2 {
        return None;
    }
    let minute = &rest[..2];
    if !hour.chars().all(|c| c.is_ascii_digit()) || !minute.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    time_hms(hour, minute, 0)
}

fn task_rank(left: &OpenTask, right: &OpenTask) -> Ordering {
    let priority = right.priority.cmp(&left.priority);
    if priority != Ordering::Equal {
        return priority;
    }
    let due = sort_key(left).cmp(&sort_key(right));
    if due != Ordering::Equal {
        return due;
    }
    left.text.cmp(&right.text)
}

fn sort_key(task: &OpenTask) -> (bool, Date) {
    match task.due.or(task.scheduled) {
        Some(date) => (false, date),
        None => (true, Date::MIN),
    }
}

fn render_tasks(tasks: &[OpenTask], limit: u32, today: Date) -> String {
    if tasks.is_empty() {
        return "No open tasks.".to_string();
    }
    let mut lines = vec!["Open tasks".to_string(), String::new()];
    for (index, task) in tasks.iter().take(limit as usize).enumerate() {
        lines.push(format_task_line(index + 1, task, today));
    }
    lines.push(String::new());
    lines.push("Reply in Liberado when you want one done.".to_string());
    lines.join("\n")
}

fn format_task_line(index: usize, task: &OpenTask, today: Date) -> String {
    let mut parts = vec![format!("{index}. {}", task.text)];
    if let Some(due) = task.due {
        parts.push(due_label(due, task.due_at, today));
    } else if let Some(label) = when_label("due", None, task.due_at) {
        parts.push(label);
    }
    if let Some(label) = when_label("scheduled", task.scheduled, task.scheduled_at) {
        parts.push(label);
    }
    if let Some(rule) = &task.recurrence {
        parts.push(format!("repeats {rule}"));
    }
    if task.in_progress {
        parts.push("in progress".to_string());
    }
    if !task.ancestors.is_empty() {
        parts.push(format!("under: {}", ancestor_path(&task.ancestors)));
    }
    if task.subtasks > 0 {
        parts.push(subtask_label(task.subtasks));
    }
    parts.push(task.path.clone());
    parts.join(" — ")
}

/// The `under:` hint: the texts of the ancestors, outermost first.
fn ancestor_path(ancestors: &[TaskRef]) -> String {
    let path = ancestors
        .iter()
        .map(|ancestor| truncate(&ancestor.text, ANCESTOR_TEXT_LIMIT))
        .collect::<Vec<_>>()
        .join(" › ");
    truncate(&path, ANCESTOR_HINT_LIMIT)
}

/// The label for the tasks inside a task.
fn subtask_label(count: usize) -> String {
    if count == 1 {
        return "1 subtask".to_string();
    }
    format!("{count} subtasks")
}

/// Cut a text to `limit` characters, with an ellipsis when it was cut.
fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn due_label(due: Date, clock: Option<Time>, today: Date) -> String {
    let label = date_label("due", due, clock);
    if due < today {
        format!("{label} (overdue)")
    } else if due == today {
        format!("{label} (today)")
    } else {
        label
    }
}

/// The label for a date and the time of day that belongs to it.
///
/// A time of day without a date still gets a label: the vault carries
/// `[dueTime:: 09:00]` on a task that has no due date.
fn when_label(kind: &str, date: Option<Date>, clock: Option<Time>) -> Option<String> {
    match (date, clock) {
        (Some(date), _) => Some(date_label(kind, date, clock)),
        (None, Some(clock)) => Some(format!("{kind} at {}", format_hhmm(clock))),
        (None, None) => None,
    }
}

fn date_label(kind: &str, date: Date, clock: Option<Time>) -> String {
    match clock {
        Some(time) => format!("{kind} {date} at {}", format_hhmm(time)),
        None => format!("{kind} {date}"),
    }
}
