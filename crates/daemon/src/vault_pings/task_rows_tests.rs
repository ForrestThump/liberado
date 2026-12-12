//! Tests for the task rows the daemon surfaces read.
//!
//! The one-time import stores a row for a task line and then drops the
//! `#task` tag from that line. The digest, the due reminders and the
//! completion log read the row for such a line, and they keep reading the
//! vault for a line the import has not taken.

use jiff::civil::{Date, DateTime};
use liberado_common::UtcStamp;
use liberado_config::VaultRemindersConfig;
use liberado_notify::log_capture::Capture;
use liberado_outbox::{
    Outbox, STATUS_DONE, STATUS_OPEN, TaskCompletion, TaskImportOutcome, TaskWrite, content_id,
    strip_task_metadata, task_identity_key, task_key,
};

use super::super::{
    DueReminderRow, ReminderTick, due_reminder_rows, record_task_completions, reminder_message,
    task_ping_message,
};
use super::{TaskRows, stable_id};

/// The note the import took. The tag is gone; the block id stays.
const IMPORTED: &str = "- [ ] Pay water 📅 2026-12-01 ^lib-aabbccdd";
/// The note the import took, for a line that carries no block id.
const IMPORTED_NO_ID: &str = "- [ ] Pay water 📅 2026-12-01";

struct World {
    _db: tempfile::TempDir,
    vault: tempfile::TempDir,
    outbox: Outbox,
}

impl World {
    fn new() -> Self {
        let db = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&db.path().join("liberado.db")).unwrap();
        Self {
            _db: db,
            vault: tempfile::tempdir().unwrap(),
            outbox,
        }
    }

    fn write(&self, rel: &str, body: &str) {
        let path = self.vault.path().join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, body).unwrap();
    }

    /// The vault holds a Tasks plugin that keeps only the lines tagged
    /// `#task`, the way a vault that was imported holds its tasks.
    fn write_tasks_data(&self) {
        self.write(
            ".obsidian/plugins/obsidian-tasks-plugin/data.json",
            r##"{"globalFilter":"#task","removeGlobalFilter":false}"##,
        );
    }

    /// Store the row of an imported line.
    fn import(&self, row: &TaskWrite) {
        let outcome = self.outbox.import_task_line(row, at()).unwrap();
        assert_eq!(outcome, TaskImportOutcome::Imported);
    }

    fn rows(&self) -> TaskRows {
        TaskRows::read(Some(&self.outbox), self.vault.path()).unwrap()
    }

    fn digest(&self) -> String {
        task_ping_message(self.vault.path(), &self.rows(), 10, today())
    }

    fn tick(&self, now: DateTime) -> ReminderTick {
        ReminderTick {
            now,
            settings: VaultRemindersConfig {
                enabled: true,
                completions: true,
                ..VaultRemindersConfig::default()
            },
            state_path: self.vault.path().join("fires.json"),
            zone: "UTC".into(),
        }
    }

    fn reminder(&self, now: DateTime) -> Option<String> {
        reminder_message(self.vault.path(), &self.tick(now), &self.rows())
    }

    fn due_rows(&self, now: DateTime) -> Vec<DueReminderRow> {
        due_reminder_rows(self.vault.path(), &self.tick(now), &self.rows())
    }

    fn record_completions(&self, now: DateTime) {
        record_task_completions(self.vault.path(), &self.tick(now), &self.outbox).unwrap();
    }

    fn completions(&self) -> Vec<TaskCompletion> {
        self.outbox.list_completions(None, 50).unwrap()
    }
}

fn at() -> UtcStamp {
    UtcStamp::from_civil_utc(2026, 12, 10, 18, 0, 0).unwrap()
}

fn today() -> Date {
    Date::new(2026, 9, 28).expect("date")
}

fn at_21_00() -> DateTime {
    DateTime::new(2026, 9, 29, 21, 0, 0, 0).expect("time")
}

/// The row the import stores for a line that carries a `^lib-` id.
fn stable_row(path: &str, line: &str, id: &str) -> TaskWrite {
    TaskWrite {
        id: id.to_string(),
        text: task_text(line),
        status: STATUS_OPEN.into(),
        due_date: Some("2026-12-01".into()),
        scheduled_date: None,
        done_date: None,
        priority: None,
        recurrence: None,
        source_note_path: path.to_string(),
        provenance: "test".into(),
        legacy_text_key: None,
        has_stable_id: stable_id(line).is_some(),
    }
}

/// The row the import stores for a line that carries no block id.
///
/// The import gives that line an id and stores the text key of the line
/// beside it.
fn text_row(path: &str, line: &str, id: &str) -> TaskWrite {
    TaskWrite {
        id: id.to_string(),
        text: task_text(line),
        status: STATUS_OPEN.into(),
        due_date: Some("2026-12-01".into()),
        scheduled_date: None,
        done_date: None,
        priority: None,
        recurrence: None,
        source_note_path: path.to_string(),
        provenance: "test".into(),
        legacy_text_key: task_identity_key(line),
        has_stable_id: false,
    }
}

/// The text the import stores for a line.
fn task_text(line: &str) -> String {
    let body = line
        .trim_start()
        .split_once(']')
        .map(|(_, after)| after.trim_start())
        .unwrap_or("");
    strip_task_metadata(body).trim().to_string()
}

/// The digest lists a task the import took, though the line lost its tag.
#[test]
fn the_digest_lists_an_imported_task_that_lost_its_tag() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", IMPORTED);
    world.import(&stable_row("Tasks/Home.md", IMPORTED, "lib-aabbccdd"));

    let message = world.digest();
    assert!(message.contains("Pay water"), "{message}");
    assert!(message.contains("due 2026-12-01"), "{message}");
}

/// The digest lists a task the import took, for a line with no block id.
#[test]
fn the_digest_lists_an_imported_task_that_has_no_block_id() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", IMPORTED_NO_ID);
    world.import(&text_row("Tasks/Home.md", IMPORTED_NO_ID, "line-00000001"));

    let message = world.digest();
    assert!(message.contains("Pay water"), "{message}");
}

/// A line the import did not take is still read from the vault.
#[test]
fn the_digest_still_reads_a_tagged_line_the_import_did_not_take() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", "- [ ] Pay water #task 📅 2026-12-01\n");

    let message = world.digest();
    assert!(message.contains("Pay water"), "{message}");
}

/// A line the import did not take and that carries no tag stays out.
#[test]
fn the_digest_leaves_an_untagged_line_without_a_row_out() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", "- [ ] Pay water 📅 2026-12-01\n");

    let message = world.digest();
    assert!(!message.contains("Pay water"), "{message}");
}

/// A task that is done in the database is not a task to work on.
#[test]
fn the_digest_leaves_a_done_row_out() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", IMPORTED);
    let mut row = stable_row("Tasks/Home.md", IMPORTED, "lib-aabbccdd");
    row.status = STATUS_DONE.into();
    world.import(&row);

    let message = world.digest();
    assert!(!message.contains("Pay water"), "{message}");
}

/// A due reminder still fires for a task the import took.
#[test]
fn a_due_reminder_fires_for_an_imported_task_that_lost_its_tag() {
    let world = World::new();
    world.write_tasks_data();
    let line = "- [ ] Pay water #remind 📅 2026-09-29 21:00 ^lib-aabbccdd";
    world.write("Home.md", line);
    world.import(&stable_row("Home.md", line, "lib-aabbccdd"));

    let message = world.reminder(at_21_00()).expect("the reminder fires");
    assert!(message.contains("Pay water"), "{message}");
    assert!(message.contains("due 2026-09-29 21:00"), "{message}");
}

/// A line the import did not take and that carries no tag does not fire.
#[test]
fn a_due_reminder_leaves_an_untagged_line_without_a_row_alone() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Home.md", "- [ ] Pay water #remind 📅 2026-09-29 21:00\n");

    assert!(world.reminder(at_21_00()).is_none());
}

/// The reminder key is built from the vault line, not from the row.
#[test]
fn the_reminder_key_of_an_imported_task_is_built_from_the_line() {
    let world = World::new();
    world.write_tasks_data();
    let line = "- [ ] Pay water #remind 📅 2026-09-29 21:00 ^lib-aabbccdd";
    world.write("Home.md", line);
    world.import(&stable_row("Home.md", line, "lib-aabbccdd"));

    let rows = world.due_rows(at_21_00());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].idempotency_key,
        task_key(
            "task",
            "Home.md",
            "due",
            "2026-09-29T21:00",
            &content_id(line),
        )
    );
}

/// The completion log still records a task the import took.
#[test]
fn the_completion_log_records_an_imported_task_that_lost_its_tag() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Home.md", "- [ ] Pay water\n");
    world.import(&text_row("Home.md", "- [ ] Pay water", "line-00000001"));
    world.record_completions(at_21_00());
    assert!(world.completions().is_empty());

    world.write("Home.md", "- [x] Pay water\n");
    world.record_completions(at_21_00());
    let rows = world.completions();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_text, "Pay water");
    assert_eq!(rows[0].path, "Home.md");
}

/// A line the import did not take and that carries no tag is not logged.
#[test]
fn the_completion_log_leaves_an_untagged_line_without_a_row_alone() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Home.md", "- [ ] Pay water\n");
    world.record_completions(at_21_00());
    world.write("Home.md", "- [x] Pay water\n");
    world.record_completions(at_21_00());
    assert!(world.completions().is_empty());
}

/// The digest names the parent of an imported task.
#[test]
fn the_digest_names_the_parent_of_an_imported_task() {
    let world = World::new();
    world.write_tasks_data();
    let child = "  - [ ] Book flights 📅 2026-12-01 ^lib-aabbccdd";
    world.write(
        "Tasks/Home.md",
        &format!("- [ ] Plan trip #task\n{child}\n"),
    );
    world.import(&stable_row("Tasks/Home.md", child, "lib-aabbccdd"));

    let message = world.digest();
    assert!(message.contains("Book flights"), "{message}");
    assert!(message.contains("under: Plan trip"), "{message}");
}

/// A row of another note does not stand for this line.
#[test]
fn a_row_of_another_note_does_not_stand_for_the_line() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", IMPORTED);
    world.import(&stable_row("Tasks/Other.md", IMPORTED, "lib-aabbccdd"));

    let message = world.digest();
    assert!(!message.contains("Pay water"), "{message}");
}

/// A row of the same note with another id does not stand for the line.
#[test]
fn a_row_with_another_id_does_not_stand_for_the_line() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", IMPORTED);
    world.import(&stable_row("Tasks/Home.md", IMPORTED, "lib-ffffffff"));

    let message = world.digest();
    assert!(!message.contains("Pay water"), "{message}");
}

/// A read that leaves rows out says so. A missing row hides its line from
/// all three surfaces, so the pass must not be silent about it.
#[test]
fn a_read_that_leaves_rows_out_logs_that_lines_are_missing() {
    let world = World::new();
    let one = "- [ ] Pay water 📅 2026-12-01 ^lib-aaaaaaaa";
    let two = "- [ ] Call dentist 📅 2026-12-01 ^lib-bbbbbbbb";
    let three = "- [ ] Book flights 📅 2026-12-01 ^lib-cccccccc";
    world.import(&stable_row("Home.md", one, "lib-aaaaaaaa"));
    world.import(&stable_row("Home.md", two, "lib-bbbbbbbb"));
    world.import(&stable_row("Home.md", three, "lib-cccccccc"));

    let logs = Capture::arm();
    let rows = TaskRows::read_up_to(Some(&world.outbox), 2).unwrap();

    let text = logs.text();
    assert!(text.contains("left rows out"), "{text}");
    assert_eq!(
        rows.notes.get("Home.md").map(|note| note.stable.len()),
        Some(2),
        "the read still returns at most its limit"
    );
}

/// A database that holds exactly the limit left nothing out, so the read says
/// nothing.
#[test]
fn a_read_at_its_limit_does_not_log() {
    let world = World::new();
    let one = "- [ ] Pay water 📅 2026-12-01 ^lib-aaaaaaaa";
    let two = "- [ ] Call dentist 📅 2026-12-01 ^lib-bbbbbbbb";
    world.import(&stable_row("Home.md", one, "lib-aaaaaaaa"));
    world.import(&stable_row("Home.md", two, "lib-bbbbbbbb"));

    let logs = Capture::arm();
    let rows = TaskRows::read_up_to(Some(&world.outbox), 2).unwrap();

    let text = logs.text();
    assert!(!text.contains("left rows out"), "{text}");
    assert_eq!(
        rows.notes.get("Home.md").map(|note| note.stable.len()),
        Some(2),
        "both rows are read"
    );
}

/// A read that stays under its limit says nothing.
#[test]
fn a_read_under_its_limit_does_not_log() {
    let world = World::new();
    let one = "- [ ] Pay water 📅 2026-12-01 ^lib-aaaaaaaa";
    world.import(&stable_row("Home.md", one, "lib-aaaaaaaa"));

    let logs = Capture::arm();
    TaskRows::read_up_to(Some(&world.outbox), 5).unwrap();

    let text = logs.text();
    assert!(!text.contains("left rows out"), "{text}");
}

/// A row that stands in a note the vault no longer holds is reported.
///
/// The note was renamed, moved or deleted. Its line lost the `#task` tag in
/// the import, so it leaves all three surfaces with nothing to show for it.
#[test]
fn a_row_of_a_note_the_vault_no_longer_holds_is_reported() {
    let world = World::new();
    world.write("Home.md", IMPORTED);
    world.import(&stable_row("Tasks/Moved.md", IMPORTED, "lib-aabbccdd"));

    let logs = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();

    let text = logs.text();
    assert!(text.contains("does not read"), "{text}");
    assert!(text.contains("Tasks/Moved.md"), "{text}");
}

/// A row whose note the daemon walker skips is reported.
///
/// The import reads `Legal/`, so it gave the line a row and dropped the
/// `#task` tag from it. The daemon never opens that note, so the line leaves
/// the digest, the due reminders and the completion log, and nothing but this
/// log says so.
#[test]
fn a_row_of_a_note_the_daemon_skips_is_reported() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Legal/Case.md", IMPORTED);
    world.import(&stable_row("Legal/Case.md", IMPORTED, "lib-aabbccdd"));

    let logs = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();
    let text = logs.text();
    drop(logs);

    assert!(text.contains("does not read"), "{text}");
    assert!(text.contains("Legal/Case.md"), "{text}");
    assert!(
        !world.digest().contains("Pay water"),
        "the digest must not read a note the walker skips"
    );
}

/// A row whose note path differs only by letter case is reported.
///
/// The walker names the note as the filesystem holds it, and a row is looked
/// up by that same name, so the check and the lookup agree. A filesystem that
/// ignores case holds the file under one name only, so the row is reported
/// instead of lost in silence.
#[test]
fn a_row_whose_note_path_differs_only_by_case_is_reported() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Tasks/Home.md", IMPORTED);
    world.import(&stable_row("tasks/home.md", IMPORTED, "lib-aabbccdd"));

    let logs = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();
    let text = logs.text();
    drop(logs);

    assert!(text.contains("does not read"), "{text}");
    assert!(text.contains("tasks/home.md"), "{text}");
    assert!(
        !world.digest().contains("Pay water"),
        "a row must not stand for a line under another name"
    );
}

/// The second read of the same note does not warn again.
///
/// A pass reads the rows on every tick, so a note that stays unread would
/// otherwise warn twice a minute for as long as it stands.
#[test]
fn a_second_read_of_the_same_note_does_not_warn_again() {
    let world = World::new();
    world.write("Home.md", IMPORTED);
    world.import(&stable_row("Tasks/Moved.md", IMPORTED, "lib-aabbccdd"));

    let first = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();
    let first_text = first.text();
    drop(first);
    assert!(first_text.contains("does not read"), "{first_text}");

    let second = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();
    let text = second.text();
    assert!(!text.contains("does not read"), "{text}");
}

/// The warning names a sample of the notes and says how many it left out.
#[test]
fn the_warning_names_a_sample_of_the_notes() {
    let world = World::new();
    world.write("Home.md", IMPORTED);
    for index in 0..12 {
        let id = format!("lib-{index:08}");
        let line = format!("- [ ] Task {index} 📅 2026-12-01 ^{id}");
        world.import(&stable_row(
            &format!("Notes/Moved{index:02}.md"),
            &line,
            &id,
        ));
    }

    let logs = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();
    let text = logs.text();

    assert!(text.contains("does not read"), "{text}");
    assert!(text.contains("and 2 more"), "{text}");
}

/// A row whose note is in the vault is not reported.
#[test]
fn a_row_of_a_note_the_vault_holds_is_not_reported() {
    let world = World::new();
    world.write("Home.md", IMPORTED);
    world.import(&stable_row("Home.md", IMPORTED, "lib-aabbccdd"));

    let logs = Capture::arm();
    TaskRows::read(Some(&world.outbox), world.vault.path()).unwrap();

    let text = logs.text();
    assert!(!text.contains("does not read"), "{text}");
}

/// An archived row is not read, so its line is not a task.
///
/// A done row keeps its line as a closed task. An archived row leaves no row
/// behind, so the line that lost its tag is not a task at all.
#[test]
fn an_archived_row_leaves_its_line_out() {
    let world = World::new();
    world.write_tasks_data();
    world.write("Home.md", IMPORTED);
    world.import(&stable_row("Home.md", IMPORTED, "lib-aabbccdd"));
    assert!(
        world
            .outbox
            .archive_task("lib-aabbccdd", at(), "test")
            .unwrap()
    );

    let message = world.digest();
    assert!(!message.contains("Pay water"), "{message}");
}

/// A second line with the same description stands on the same row.
///
/// The text key is the description of the line, not the line. This is a known
/// limit of the read: the import compares the fields of the row with the line
/// before it trusts the key, and this read does not.
#[test]
fn a_second_line_with_the_same_text_stands_on_the_same_row() {
    let world = World::new();
    world.write_tasks_data();
    let imported = "- [ ] Pay water 📅 2026-12-01";
    world.write("Home.md", &format!("{imported}\n- [ ] Pay water\n"));
    world.import(&text_row("Home.md", imported, "line-00000001"));

    let message = world.digest();
    assert_eq!(message.matches("Pay water").count(), 2, "{message}");
}

/// A done row closes a second line with the same description.
#[test]
fn a_done_row_closes_a_second_line_with_the_same_text() {
    let world = World::new();
    world.write_tasks_data();
    let imported = "- [ ] Pay water 📅 2026-12-01";
    world.write("Home.md", &format!("{imported}\n- [ ] Pay water\n"));
    let mut row = text_row("Home.md", imported, "line-00000001");
    row.status = STATUS_DONE.into();
    world.import(&row);

    let message = world.digest();
    assert!(!message.contains("Pay water"), "{message}");
}
