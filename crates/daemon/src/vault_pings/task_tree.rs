//! The list structure of a note: which task sits inside which.
//!
//! TurboVault's parser reads one task per line and knows nothing about the
//! list structure around that line. A nested task therefore arrives as a
//! sibling of the task that holds it. This module adds the missing
//! structure: it walks the raw note text, finds the markdown list items, and
//! keeps a stack of the items that enclose each other.
//!
//! The rules follow the Obsidian Tasks plugin:
//!
//! - The parent of a task is the closest task that encloses it.
//! - Plain bullets, and checkboxes the global filter rejects, are skipped on
//!   the way up to that parent.
//! - A heading ends the nesting.
//! - A line that is not a list item, at an indent of its own or less, ends
//!   the nesting.
//! - A fenced code block holds no list items.
//! - The hierarchy never crosses a note.
//!
//! The parser stays the authority on what a task is. A list item becomes a
//! task here only when TurboVault parsed a task on the same line and the
//! Obsidian Tasks global filter accepts that task, or a task row in
//! `liberado.db` stands for that line.
//!
//! Indent is counted in columns. A tab counts as four columns, which is one
//! indent level, so a tab and four spaces name the same depth.

use std::collections::{HashMap, HashSet};

use turbovault_core::TaskItem;

use super::task_rows::{NoteTasks, TaskState};
use super::tasks::source_line;

/// The columns a tab is worth when the indent of a line is counted.
const TAB_COLUMNS: usize = 4;

/// One task in the list structure of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskNode {
    /// The line the task is on, counted from 1.
    pub(crate) line: usize,
    /// The text the digest shows for the task.
    pub(crate) text: String,
    /// The closest task that encloses this one.
    pub(crate) parent: Option<usize>,
    /// The tasks directly inside this one.
    pub(crate) children: Vec<usize>,
    /// The tasks that enclose this one, outermost first.
    pub(crate) ancestors: Vec<usize>,
}

/// A reference to a task, as the digest shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskRef {
    /// The line the task is on, counted from 1.
    pub(crate) line: usize,
    /// The note the task is in.
    pub(crate) path: String,
    /// The text the digest shows for the task.
    pub(crate) text: String,
}

/// The task hierarchy of one note.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskTree {
    nodes: Vec<TaskNode>,
    by_line: HashMap<usize, usize>,
}

impl TaskTree {
    /// The node of the task on `line`, when that line holds a task.
    pub(crate) fn index_at_line(&self, line: usize) -> Option<usize> {
        self.by_line.get(&line).copied()
    }

    /// The node at `index`.
    pub(crate) fn node(&self, index: usize) -> &TaskNode {
        &self.nodes[index]
    }

    /// The number of descendants of `index` that are in `listed`.
    ///
    /// A descendant counts once, however deep it sits.
    pub(crate) fn listed_descendant_count(&self, index: usize, listed: &HashSet<usize>) -> usize {
        self.nodes[index]
            .children
            .iter()
            .map(|child| {
                let line = self.nodes[*child].line;
                let here = usize::from(listed.contains(&line));
                here + self.listed_descendant_count(*child, listed)
            })
            .sum()
    }
}

/// Build the task hierarchy of one note.
///
/// `tasks` are the tasks TurboVault parsed from the same note. A list item
/// is a task here when the parser found a task on its line and the Obsidian
/// Tasks global filter accepts it, or a task row stands for that line. A
/// task that is done is still a task here: the hierarchy is structural, and a
/// done parent is the parent of its open child.
pub(crate) fn build_task_tree(text: &str, tasks: &[TaskItem], note: &NoteTasks) -> TaskTree {
    let items = scan_list_items(text);
    let parsed: HashMap<usize, &TaskItem> = tasks
        .iter()
        .map(|task| (task.position.line, task))
        .collect();
    let mut tree = TaskTree::default();
    for (index, item) in items.iter().enumerate() {
        let Some(task) = parsed.get(&item.line) else {
            continue;
        };
        if !item.is_task || note.state(source_line(text, item.line), task) == TaskState::NotATask {
            continue;
        }
        let parent = nearest_task_ancestor(&items, index, &tree);
        let node = TaskNode {
            line: item.line,
            text: note.display_text(task),
            parent,
            children: Vec::new(),
            ancestors: ancestor_chain(&tree, parent),
        };
        let node_index = tree.nodes.len();
        if let Some(parent) = parent {
            tree.nodes[parent].children.push(node_index);
        }
        tree.by_line.insert(item.line, node_index);
        tree.nodes.push(node);
    }
    tree
}

/// The closest ancestor of `index` that is a task.
///
/// The walk skips the list items that are not tasks: a plain bullet, or a
/// checkbox the global filter rejects.
fn nearest_task_ancestor(items: &[ListItem], index: usize, tree: &TaskTree) -> Option<usize> {
    let mut current = items[index].parent;
    while let Some(ancestor) = current {
        if let Some(node) = tree.index_at_line(items[ancestor].line) {
            return Some(node);
        }
        current = items[ancestor].parent;
    }
    None
}

/// The chain of ancestors of a node, outermost first.
fn ancestor_chain(tree: &TaskTree, parent: Option<usize>) -> Vec<usize> {
    let Some(parent) = parent else {
        return Vec::new();
    };
    let mut chain = tree.node(parent).ancestors.clone();
    chain.push(parent);
    chain
}

/// A markdown list item found in a note.
#[derive(Debug, Clone)]
struct ListItem {
    /// The line the item is on, counted from 1.
    line: usize,
    /// The indent of the item, in columns.
    indent: usize,
    /// Whether the item carries a checkbox.
    is_task: bool,
    /// The item that encloses this one.
    parent: Option<usize>,
}

/// The list items of a note, with the item that encloses each one.
fn scan_list_items(text: &str) -> Vec<ListItem> {
    let mut items: Vec<ListItem> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut fence: Option<Fence> = None;

    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if let Some(open) = fence {
            if open.closes(line) {
                fence = None;
            }
            continue;
        }
        if let Some(open) = Fence::open(line) {
            fence = Some(open);
            continue;
        }
        if is_heading(line) {
            stack.clear();
            continue;
        }
        match list_item(line) {
            Some(raw) => push_item(&mut items, &mut stack, number, raw),
            None => {
                if !line.trim().is_empty() {
                    end_nesting(&items, &mut stack, indent_columns(line));
                }
            }
        }
    }
    items
}

/// Put a list item on the stack, under the item that encloses it.
fn push_item(items: &mut Vec<ListItem>, stack: &mut Vec<usize>, line: usize, raw: RawItem) {
    while stack
        .last()
        .is_some_and(|top| items[*top].indent >= raw.indent)
    {
        stack.pop();
    }
    let parent = stack.last().copied();
    items.push(ListItem {
        line,
        indent: raw.indent,
        is_task: raw.is_task,
        parent,
    });
    stack.push(items.len() - 1);
}

/// End the nesting a line that is not a list item is too shallow for.
fn end_nesting(items: &[ListItem], stack: &mut Vec<usize>, indent: usize) {
    while stack.last().is_some_and(|top| items[*top].indent >= indent) {
        stack.pop();
    }
}

/// A list item marker at the start of a line.
struct RawItem {
    /// The indent of the item, in columns.
    indent: usize,
    /// Whether the item carries a checkbox.
    is_task: bool,
}

/// The list item a line starts with, if it starts with one.
fn list_item(line: &str) -> Option<RawItem> {
    let indent = indent_columns(line);
    let rest = line.trim_start();
    let after_marker = marker_end(rest)?;
    let is_task = starts_checkbox(&rest[after_marker..]);
    Some(RawItem { indent, is_task })
}

/// The end of the list marker at the start of `text`, when there is one.
///
/// A bullet is `-`, `*` or `+`. An ordered marker is a number with `.` or
/// `)`. Both need a space after them.
fn marker_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    match bytes.first() {
        Some(b'-') | Some(b'*') | Some(b'+') => {
            if text.len() == 1 || text[1..].starts_with([' ', '\t']) {
                Some(1)
            } else {
                None
            }
        }
        Some(byte) if byte.is_ascii_digit() => {
            let digits = bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            let rest = &text[digits..];
            if !matches!(rest.chars().next(), Some('.') | Some(')')) {
                return None;
            }
            if !rest[1..].starts_with([' ', '\t']) {
                return None;
            }
            Some(digits + 1)
        }
        _ => None,
    }
}

/// Whether the text after a list marker starts with a checkbox.
///
/// The markers are the ones TurboVault reads: an empty box, a done box, an
/// in-progress box, and a cancelled box.
fn starts_checkbox(text: &str) -> bool {
    let Some(rest) = text.trim_start().strip_prefix('[') else {
        return false;
    };
    let Some(marker) = rest.chars().next() else {
        return false;
    };
    if !matches!(marker, ' ' | 'x' | 'X' | '/' | '-') {
        return false;
    }
    rest[marker.len_utf8()..].starts_with(']')
}

/// The indent of a line, in columns. A tab counts as four columns.
fn indent_columns(line: &str) -> usize {
    let mut columns = 0;
    for ch in line.chars() {
        match ch {
            ' ' => columns += 1,
            '\t' => columns += TAB_COLUMNS,
            _ => break,
        }
    }
    columns
}

/// Whether a line is an ATX heading.
fn is_heading(line: &str) -> bool {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return false;
    }
    match trimmed.chars().nth(hashes) {
        None => true,
        Some(ch) => ch == ' ' || ch == '\t',
    }
}

/// A fenced code block.
#[derive(Debug, Clone, Copy)]
struct Fence {
    /// The character the fence is made of.
    marker: char,
    /// How many characters the fence has.
    length: usize,
}

impl Fence {
    /// The fence a line opens, if it opens one.
    ///
    /// Leading spaces and tabs are the same indent. A tab-indented fence
    /// hides the list items inside it the same way a space-indented fence does.
    fn open(line: &str) -> Option<Fence> {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let marker = trimmed.chars().next()?;
        if marker != '`' && marker != '~' {
            return None;
        }
        let length = trimmed.chars().take_while(|ch| *ch == marker).count();
        if length < 3 {
            return None;
        }
        Some(Fence { marker, length })
    }

    /// Whether a line closes this fence.
    fn closes(&self, line: &str) -> bool {
        let trimmed = line.trim();
        let length = trimmed.chars().take_while(|ch| *ch == self.marker).count();
        length >= self.length && trimmed.chars().all(|ch| ch == self.marker)
    }
}
