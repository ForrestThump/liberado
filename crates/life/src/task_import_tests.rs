//! Tests for the `#task` tag rewrite of the one-time import.

use super::*;

/// The row the import leaves for a line.
fn row_for(line: &str) -> TaskRecord {
    let write = task_write_from_line("Tasks/Inbox.md", line, "").expect("a task line");
    TaskRecord {
        id: write.id,
        text: write.text,
        status: write.status,
        due_date: write.due_date,
        scheduled_date: write.scheduled_date,
        done_date: write.done_date,
        priority: write.priority,
        recurrence: write.recurrence,
        source_note_path: write.source_note_path,
        provenance: write.provenance,
        legacy_text_key: write.legacy_text_key,
        has_stable_id: write.has_stable_id,
    }
}

/// A note import whose lines each have a row that holds what the line says.
fn imported_with_rows(lines: &[&str]) -> NoteImport {
    let mut imported = NoteImport::default();
    for line in lines {
        let row = row_for(line);
        imported.stored.insert(row.id.clone(), row);
    }
    imported
}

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

/// Two tags at the start of a line both claim the space between them, so the
/// ranges overlap. The cut must not run backwards. A task line never starts
/// with a tag, so the space that is left does not reach a task.
#[test]
fn two_tags_at_the_start_of_a_line_do_not_panic() {
    assert_eq!(strip_task_tag("#task #task").as_deref(), Some(""));
    assert_eq!(strip_task_tag("#task #task text").as_deref(), Some(" text"));
}

/// A line with a row loses its tag.
#[test]
fn a_line_with_a_row_loses_its_tag() {
    let imported = imported_with_rows(&["- [ ] Pay water ^lib-abc12345"]);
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

/// A line whose row holds older text keeps its tag. The import never changes
/// a stored row, so that row does not stand for the line the note holds now.
#[test]
fn a_line_whose_row_holds_older_text_keeps_its_tag() {
    let imported = imported_with_rows(&["- [ ] Pay water ^lib-abc12345"]);
    assert_eq!(
        rewritten_line(
            "Tasks/Inbox.md",
            "- [ ] Pay the water bill ^lib-abc12345 #task",
            &imported
        ),
        None
    );
}

/// A failed line that carries no `#task` tag is left alone, so the import
/// does not write a note it has no tag to rewrite.
#[test]
fn a_failed_line_without_the_tag_is_left_alone() {
    let mut imported = NoteImport::default();
    imported.failed.insert("lib-abc12345".into());
    assert_eq!(
        rewritten_line("Tasks/Inbox.md", "- [ ] Pay water ^lib-abc12345", &imported),
        None
    );
}

/// A line an earlier import stored under the fallback id is left alone, so the
/// pass never inserts a second row for one line.
#[test]
fn a_line_an_earlier_import_stored_under_another_id_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let path = "Tasks/Inbox.md";
    let line = "- [ ] Pay water ^lib-abc12345 #task";
    let before = parse_life_task(path, line).expect("a task line");
    assert!(!before.has_stable_id, "the trailing tag hides the block id");
    outbox
        .insert_task(
            &TaskWrite {
                id: before.id.clone(),
                text: before.text.clone(),
                status: before.status.clone(),
                due_date: None,
                scheduled_date: None,
                done_date: None,
                priority: None,
                recurrence: None,
                source_note_path: path.into(),
                provenance: "{}".into(),
                legacy_text_key: task_identity_key(line),
                has_stable_id: false,
            },
            UtcStamp::now(),
        )
        .unwrap();

    let write = task_write_from_line(path, line, "{}").expect("a task line");
    assert_eq!(write.id, "lib-abc12345");
    assert!(an_earlier_row_stands_for(&outbox, path, line, &write).unwrap());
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
    let imported = imported_with_rows(&["- [ ] Pay water ^lib-abc12345"]);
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
