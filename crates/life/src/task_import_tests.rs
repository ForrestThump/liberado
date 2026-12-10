//! Tests for the `#task` tag rewrite of the one-time import.

use super::*;

/// A tag at the end of the line goes with the space before it.
#[test]
fn a_tag_at_the_end_of_the_line_goes() {
    assert_eq!(
        strip_task_tag("- [ ] Pay water #task").as_deref(),
        Some("- [ ] Pay water")
    );
}

/// A tag in the middle of the line goes with the space before it, so the
/// text after it keeps its separator.
#[test]
fn a_tag_in_the_middle_of_the_line_goes() {
    assert_eq!(
        strip_task_tag("- [ ] Pay water #task 📅 2026-12-01").as_deref(),
        Some("- [ ] Pay water 📅 2026-12-01")
    );
}

/// A line without the tag is not a line to change.
#[test]
fn a_line_without_the_tag_is_untouched() {
    assert_eq!(strip_task_tag("- [ ] Pay water"), None);
}

/// A longer tag is another tag. The Tasks plugin matches the whole token.
#[test]
fn a_longer_tag_stays() {
    assert_eq!(strip_task_tag("- [ ] Pay water #tasks"), None);
    assert_eq!(strip_task_tag("- [ ] Pay water #task/sub"), None);
    assert_eq!(strip_task_tag("- [ ] Pay water #taskforce"), None);
}

/// The tag is matched without case, the way the plugin matches it.
#[test]
fn the_tag_is_matched_without_case() {
    assert_eq!(
        strip_task_tag("- [ ] Pay water #TASK").as_deref(),
        Some("- [ ] Pay water")
    );
}

/// Every tag on the line goes. One tag left behind would still be read as a
/// task by the digest.
#[test]
fn every_tag_on_the_line_goes() {
    assert_eq!(
        strip_task_tag("- [ ] Pay water #task #task 📅 2026-12-01").as_deref(),
        Some("- [ ] Pay water 📅 2026-12-01")
    );
}

/// A nested task line keeps its indent.
#[test]
fn an_indented_line_keeps_its_indent() {
    assert_eq!(
        strip_task_tag("  - [ ] Child #task").as_deref(),
        Some("  - [ ] Child")
    );
}

/// The first token of an indented line starts after the indent, so the cut
/// lands on the tag and not on the text before it.
#[test]
fn a_token_range_starts_after_the_indent() {
    let ranges: Vec<_> = tokens("  - [ ] Child #task").collect();
    assert_eq!(ranges.first(), Some(&(2, 3, "-")));
    assert_eq!(ranges.last(), Some(&(14, 19, "#task")));
}

/// A line whose body is only the tag keeps its tag: there is no task left to
/// describe.
#[test]
fn a_line_whose_body_is_only_the_tag_keeps_it() {
    let line = "- [ ] #task";
    assert_eq!(effective_line("Tasks/Inbox.md", line).as_ref(), line);
}

/// A line that is not a task keeps its tag.
#[test]
fn a_line_that_is_not_a_task_keeps_its_tag() {
    let line = "not a task #task";
    assert_eq!(effective_line("Tasks/Inbox.md", line).as_ref(), line);
}

/// The mark goes before the block id, because the id must stay the last
/// token.
#[test]
fn the_duplicate_mark_goes_before_the_block_id() {
    assert_eq!(
        marked_duplicate("- [ ] Pay water ^lib-abc12345 #task").as_deref(),
        Some("- [ ] Pay water #duplicate ^lib-abc12345 #task")
    );
}

/// A line with no block id takes the mark at the end.
#[test]
fn the_duplicate_mark_goes_at_the_end_without_a_block_id() {
    assert_eq!(
        marked_duplicate("- [ ] Pay water #task").as_deref(),
        Some("- [ ] Pay water #task #duplicate")
    );
}

/// A line that already carries the mark is left alone, so a second run does
/// not add a second mark.
#[test]
fn a_marked_line_is_left_alone() {
    let line = "- [ ] Pay water #duplicate ^lib-abc12345 #task";
    assert_eq!(marked_duplicate(line), None);
}

/// A line with a row loses its tag.
#[test]
fn a_line_with_a_row_loses_its_tag() {
    let mut imported = NoteImport::default();
    imported.stored.insert("lib-abc12345".into());
    assert_eq!(
        rewritten_line(
            "Tasks/Inbox.md",
            "- [ ] Pay water ^lib-abc12345 #task",
            &imported
        )
        .as_deref(),
        Some("- [ ] Pay water ^lib-abc12345")
    );
}

/// A line whose import failed keeps its tag and gains the mark.
#[test]
fn a_line_whose_import_failed_is_marked() {
    let mut imported = NoteImport::default();
    imported.failed.insert("lib-abc12345".into());
    assert_eq!(
        rewritten_line(
            "Tasks/Inbox.md",
            "- [ ] Pay water ^lib-abc12345 #task",
            &imported
        )
        .as_deref(),
        Some("- [ ] Pay water #duplicate ^lib-abc12345 #task")
    );
}

/// A line the import never saw keeps its tag. A task is never hidden without
/// a row to stand for it.
#[test]
fn a_line_without_a_row_keeps_its_tag() {
    let imported = NoteImport::default();
    assert_eq!(
        rewritten_line(
            "Tasks/Inbox.md",
            "- [ ] Pay water ^lib-abc12345 #task",
            &imported
        ),
        None
    );
}

/// The note keeps its line endings and the lines it does not change.
#[test]
fn a_note_keeps_its_line_endings_and_its_other_lines() {
    let mut imported = NoteImport::default();
    imported.stored.insert("lib-abc12345".into());
    let note = note_with_task_tags(
        "Tasks/Inbox.md",
        "# Inbox\r\n- [ ] Pay water ^lib-abc12345 #task\r\n- [ ] Call dentist #task\r\n",
        &imported,
    )
    .unwrap();
    assert_eq!(
        note,
        "# Inbox\r\n- [ ] Pay water ^lib-abc12345\r\n- [ ] Call dentist #task\r\n"
    );
}

/// A note with nothing to change is not written.
#[test]
fn a_note_with_nothing_to_change_is_not_written() {
    let imported = NoteImport::default();
    assert_eq!(
        note_with_task_tags("Tasks/Inbox.md", "# Inbox\n- [ ] Pay water\n", &imported),
        None
    );
}
