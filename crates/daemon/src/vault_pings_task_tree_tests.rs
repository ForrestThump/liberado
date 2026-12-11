//! Tests for the task hierarchy of a note and the digest it produces.
//!
//! The hierarchy follows the Obsidian Tasks parent semantics: the parent of a
//! task is the closest task that holds it, and plain bullets and rejected
//! checkboxes on the way up are skipped.

use std::path::Path;

use jiff::civil::Date;

use super::task_ping_message;
use super::task_rows::{NoteTasks, TaskRows};
use super::task_tree::build_task_tree;
use super::tasks::{OpenTask, collect_tasks, parse_tasks_for_jobs};
use turbovault_plugin_tasks::TasksConfig;

const TASKS_DATA: &str = r##"{"globalFilter":"#task","removeGlobalFilter":false}"##;

fn day(year: i32, month: u32, date: u32) -> Date {
    Date::new(
        i16::try_from(year).expect("year"),
        i8::try_from(month).expect("month"),
        i8::try_from(date).expect("day"),
    )
    .expect("valid date")
}

fn today() -> Date {
    day(2026, 9, 28)
}

fn write_note(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}

fn write_tasks_data(root: &Path, body: &str) {
    write_note(
        root,
        ".obsidian/plugins/obsidian-tasks-plugin/data.json",
        body,
    );
}

/// A note with the given body, and the digest of that note.
fn digest_of(body: &str) -> String {
    let root = tempfile::tempdir().unwrap();
    write_tasks_data(root.path(), TASKS_DATA);
    write_note(root.path(), "Tasks/Home.md", body);
    task_ping_message(root.path(), &TaskRows::default(), 10, today())
}

fn tasks_config() -> TasksConfig {
    TasksConfig::from_obsidian_data(TASKS_DATA.as_bytes()).expect("tasks config")
}

/// The rule one note is read by, with no task rows.
fn note_tasks<'a>(config: &'a TasksConfig, rows: &'a TaskRows) -> NoteTasks<'a> {
    NoteTasks::new(config, rows, "Tasks/Home.md")
}

/// The open task with that text.
fn task_named<'a>(tasks: &'a [OpenTask], text: &str) -> &'a OpenTask {
    tasks
        .iter()
        .find(|task| task.text == text)
        .unwrap_or_else(|| panic!("no task named {text:?}"))
}

#[test]
fn a_nested_task_names_its_parent_and_the_parent_counts_the_subtasks() {
    let message = digest_of(
        "\
- [ ] Plan trip #task 📅 2026-12-01
    - [ ] Book flights #task 🕘 09:00 📅 2026-11-30
",
    );
    assert!(
        message.contains("Book flights — due 2026-11-30 at 09:00 — under: Plan trip"),
        "{message}"
    );
    assert!(
        message.contains("Plan trip — due 2026-12-01 — 1 subtask"),
        "{message}"
    );
}

#[test]
fn three_levels_name_every_ancestor_outermost_first() {
    let message = digest_of(
        "\
- [ ] Level one #task
  - [ ] Level two #task
    - [ ] Level three #task
",
    );
    assert!(
        message.contains("Level three — under: Level one › Level two"),
        "{message}"
    );
    assert!(
        message.contains("Level two — under: Level one"),
        "{message}"
    );
    assert!(!message.contains("Level one — under:"), "{message}");
}

#[test]
fn a_plain_bullet_between_the_parent_and_the_child_is_skipped() {
    let message = digest_of(
        "\
- [ ] Grandparent #task
    - plain note bullet
        - [ ] Child #task
",
    );
    assert!(message.contains("Child — under: Grandparent"), "{message}");
}

#[test]
fn a_checkbox_the_filter_rejects_between_is_skipped() {
    let message = digest_of(
        "\
- [ ] Parent #task
    - [ ] no tag
        - [ ] Child #task
",
    );
    assert!(message.contains("Child — under: Parent"), "{message}");
    assert!(!message.contains("no tag"), "{message}");
}

#[test]
fn a_taskforce_line_is_not_a_parent() {
    let message = digest_of(
        "\
- [ ] Parent #task
    - [ ] Force #taskforce
        - [ ] Child #task
",
    );
    assert!(message.contains("Child — under: Parent"), "{message}");
    assert!(!message.contains("Force"), "{message}");
}

#[test]
fn a_done_parent_is_still_the_parent_of_its_open_child() {
    let message = digest_of(
        "\
- [x] Done parent #task
    - [ ] Open child #task
",
    );
    assert!(
        message.contains("Open child — under: Done parent"),
        "{message}"
    );
    assert!(!message.contains("1. Done parent"), "{message}");
}

#[test]
fn a_sibling_after_a_nested_block_goes_back_to_its_own_parent() {
    let message = digest_of(
        "\
- [ ] A #task
    - [ ] A one #task
- [ ] B #task
    - [ ] B one #task
",
    );
    assert!(message.contains("A one — under: A"), "{message}");
    assert!(message.contains("B one — under: B"), "{message}");
    assert!(!message.contains("B — under:"), "{message}");
}

#[test]
fn a_heading_ends_the_nesting() {
    let message = digest_of(
        "\
- [ ] Above #task
## Heading
    - [ ] Below #task
",
    );
    assert!(!message.contains("under:"), "{message}");
}

#[test]
fn a_fenced_code_block_holds_no_list_item() {
    let message = digest_of(
        "\
- [ ] Parent #task
```
- [ ] Fenced #task
```
    - [ ] Child #task
",
    );
    assert!(message.contains("Child — under: Parent"), "{message}");
    assert!(!message.contains("Fenced"), "{message}");
}

#[test]
fn a_tab_indented_fence_does_not_end_the_nesting() {
    let message = digest_of(
        "\
- [ ] Parent #task
    - [ ] Child #task
\t```
\t```
        - [ ] After #task
",
    );
    assert!(
        message.contains("After — under: Parent › Child"),
        "{message}"
    );
    assert!(
        message.contains("Child — under: Parent — 1 subtask —"),
        "{message}"
    );
}

#[test]
fn two_spaces_four_spaces_and_a_tab_all_nest() {
    let message = digest_of(
        "\
- [ ] Root #task
  - [ ] Two spaces #task
    - [ ] Four spaces #task
\t- [ ] Tab #task
",
    );
    assert!(message.contains("Two spaces — under: Root"), "{message}");
    assert!(
        message.contains("Four spaces — under: Root › Two spaces"),
        "{message}"
    );
    assert!(
        message.contains("Tab — under: Root › Two spaces"),
        "{message}"
    );
}

/// A tab is one indent level, which is four columns. A child under a task
/// that sits two columns in is therefore still a child of that task.
#[test]
fn a_tab_counts_as_four_columns() {
    let message = digest_of(
        "\
- [ ] A #task
  - [ ] B #task
\t- [ ] C #task
",
    );
    assert!(message.contains("C — under: A › B"), "{message}");
}

#[test]
fn an_ordered_list_item_can_hold_a_task() {
    let message = digest_of(
        "\
1. [ ] Ordered parent #task
   1. [ ] Ordered child #task
",
    );
    assert!(
        message.contains("Ordered child — under: Ordered parent"),
        "{message}"
    );
}

#[test]
fn a_nested_child_keeps_its_date_and_clock() {
    let message = digest_of(
        "\
- [ ] Parent #task
    - [ ] Child #task 📅 2026-11-07 🕘 09:00
",
    );
    assert!(
        message.contains("Child — due 2026-11-07 at 09:00 — under: Parent"),
        "{message}"
    );
}

#[test]
fn a_long_ancestor_text_is_cut_to_one_line() {
    let long = "a".repeat(120);
    let message = digest_of(&format!("- [ ] {long} #task\n  - [ ] Child #task\n"));
    let hint = message
        .split("under: ")
        .nth(1)
        .expect("the child names its parent")
        .split(" — ")
        .next()
        .expect("the hint has a text");
    assert!(hint.ends_with('…'), "{hint}");
    assert!(hint.chars().count() <= 80, "{hint}");
}

/// The digest of a note without hierarchy reads exactly as it did before the
/// hierarchy existed.
#[test]
fn a_flat_task_digest_is_unchanged() {
    let message = digest_of("- [ ] call clinic #task 📅 2026-09-28\n");
    assert_eq!(
        message,
        "Open tasks\n\n1. call clinic — due 2026-09-28 (today) — Tasks/Home.md\n\nReply in Liberado when you want one done."
    );
}

/// The example from the pull request: a parent, a plain bullet, a child, and
/// a grandchild. The whole digest is pinned here, so the spec and the code
/// hold each other in place.
#[test]
fn the_dogfood_note_reads_as_documented() {
    let message = digest_of(
        "\
- [ ] Plan trip #task 📅 2026-12-01
    - plain note bullet
    - [ ] Book flights #task 🕘 09:00 📅 2026-11-30
        - [ ] Pick dates #task
- [ ] Unrelated #task
",
    );
    assert_eq!(
        message,
        "Open tasks\n\n\
1. Book flights — due 2026-11-30 at 09:00 — under: Plan trip — 1 subtask — Tasks/Home.md\n\
2. Plan trip — due 2026-12-01 — 2 subtasks — Tasks/Home.md\n\
3. Pick dates — under: Plan trip › Book flights — Tasks/Home.md\n\
4. Unrelated — Tasks/Home.md\n\n\
Reply in Liberado when you want one done."
    );
}

/// An open task carries the task that holds it, and the tasks it holds.
#[test]
fn an_open_task_carries_its_parent_and_its_children() {
    let note_text = "\
- [ ] Plan trip #task 📅 2026-12-01
    - [ ] Book flights #task 🕘 09:00 📅 2026-11-30
        - [ ] Pick dates #task
";
    let config = tasks_config();
    let rows = TaskRows::default();
    let note = note_tasks(&config, &rows);
    let tasks = collect_tasks(note_text, today(), &note);
    let trip = task_named(&tasks, "Plan trip");
    let flights = task_named(&tasks, "Book flights");
    let dates = task_named(&tasks, "Pick dates");

    let parent = flights.parent.as_ref().expect("Book flights has a parent");
    assert_eq!(parent.text, "Plan trip");
    assert_eq!(parent.line, 1);
    assert_eq!(parent.path, "Tasks/Home.md");

    assert_eq!(trip.children.len(), 1);
    assert_eq!(trip.children[0].text, "Book flights");
    assert_eq!(trip.children[0].line, 2);
    assert_eq!(trip.children[0].path, "Tasks/Home.md");

    assert_eq!(flights.children.len(), 1);
    assert_eq!(flights.children[0].text, "Pick dates");
    assert_eq!(flights.children[0].line, 3);

    assert_eq!(
        dates.parent.as_ref().expect("Pick dates has a parent").text,
        "Book flights"
    );
    assert_eq!(dates.ancestors.len(), 2);
    assert_eq!(dates.ancestors[0].text, "Plan trip");
    assert_eq!(dates.ancestors[1].text, "Book flights");
}

/// A parent whose only child is done holds no open task, so the digest says
/// nothing about subtasks.
#[test]
fn a_parent_whose_only_child_is_done_shows_no_subtask_count() {
    let note_text = "\
- [ ] Parent #task
    - [x] Done child #task
";
    let message = digest_of(note_text);
    assert!(message.contains("1. Parent — Tasks/Home.md"), "{message}");
    assert!(!message.contains("subtask"), "{message}");

    let config = tasks_config();
    let rows = TaskRows::default();
    let note = note_tasks(&config, &rows);
    let tasks = collect_tasks(note_text, today(), &note);
    let parent = task_named(&tasks, "Parent");
    assert!(parent.children.is_empty());
    assert_eq!(parent.subtasks, 0);
}

/// The tree holds the parent, the children and the ancestors of every task.
#[test]
fn the_tree_holds_the_parent_the_children_and_the_ancestors() {
    let note_text = "\
- [ ] Grandparent #task
    - [ ] Parent #task
        - [ ] Child #task
";
    let config = tasks_config();
    let rows = TaskRows::default();
    let note = note_tasks(&config, &rows);
    let parsed = parse_tasks_for_jobs(note_text);
    let tree = build_task_tree(note_text, &parsed, &note);

    let grandparent = tree.index_at_line(1).expect("grandparent");
    let parent = tree.index_at_line(2).expect("parent");
    let child = tree.index_at_line(3).expect("child");

    assert_eq!(tree.node(grandparent).children, vec![parent]);
    assert_eq!(tree.node(grandparent).ancestors, Vec::<usize>::new());
    assert_eq!(tree.node(parent).parent, Some(grandparent));
    assert_eq!(tree.node(parent).children, vec![child]);
    assert_eq!(tree.node(parent).ancestors, vec![grandparent]);
    assert_eq!(tree.node(child).parent, Some(parent));
    assert_eq!(tree.node(child).ancestors, vec![grandparent, parent]);
    assert_eq!(tree.node(child).text, "Child");
}

/// A done task is part of the structure even though the digest does not list
/// it. Its open child still names it.
#[test]
fn a_done_task_is_part_of_the_structure() {
    let note_text = "\
- [x] Done parent #task
    - [ ] Open child #task
";
    let config = tasks_config();
    let rows = TaskRows::default();
    let note = note_tasks(&config, &rows);
    let parsed = parse_tasks_for_jobs(note_text);
    let tree = build_task_tree(note_text, &parsed, &note);

    let parent = tree.index_at_line(1).expect("parent");
    let child = tree.index_at_line(2).expect("child");
    assert_eq!(tree.node(child).parent, Some(parent));
    assert_eq!(tree.node(parent).children, vec![child]);
}

/// A line that is not a list item, at the indent of the task or less, ends
/// the nesting.
#[test]
fn a_paragraph_line_ends_the_nesting() {
    let note_text = "\
- [ ] Parent #task

A paragraph line.

    - [ ] Child #task
";
    let config = tasks_config();
    let rows = TaskRows::default();
    let note = note_tasks(&config, &rows);
    let parsed = parse_tasks_for_jobs(note_text);
    let tree = build_task_tree(note_text, &parsed, &note);

    let parent = tree.index_at_line(1).expect("the parent is a task");
    let child = tree.index_at_line(5).expect("the child is a task");
    assert_eq!(tree.node(child).parent, None);
    assert!(tree.node(parent).children.is_empty());
}
