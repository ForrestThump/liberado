use std::path::Path;

use jiff::SignedDuration;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use liberado_common::UtcStamp;
use liberado_config::VaultRemindersConfig;
use liberado_outbox::{
    EnqueueOutcome, NewReminder, Outbox, OutboxSource, PRECISION_DATE, PRECISION_TAP,
    PRECISION_TICK, RES_COMPLETED, SOURCE_LIBERADO, SOURCE_OBSIDIAN, TaskCompletion,
    liberado_tap_completion,
};

use super::super::ReminderTick;
use super::{record_task_completions, record_with_rows};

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

    fn run(&self, now: DateTime) {
        self.run_with(now, true, true);
    }

    fn run_with(&self, now: DateTime, enabled: bool, completions: bool) {
        let tick = self.tick_with(now, enabled, completions);
        record_task_completions(self.vault.path(), &tick, &self.outbox).unwrap();
    }

    /// The pass when the task row read failed.
    fn run_failed_read(&self, now: DateTime) {
        let tick = self.tick_with(now, true, true);
        let rows = Err(liberado_outbox::Error::Invalid(
            "task row read failed".into(),
        ));
        record_with_rows(self.vault.path(), &tick, &self.outbox, rows).unwrap();
    }

    fn tick_with(&self, now: DateTime, enabled: bool, completions: bool) -> ReminderTick {
        ReminderTick {
            now,
            settings: VaultRemindersConfig {
                enabled,
                completions,
                ..VaultRemindersConfig::default()
            },
            state_path: self.vault.path().join("fires.json"),
            zone: "UTC".into(),
        }
    }

    fn rows(&self) -> Vec<TaskCompletion> {
        self.outbox.list_completions(None, 50).unwrap()
    }

    fn live(&self) -> usize {
        self.rows()
            .iter()
            .filter(|row| row.voided_at.is_none())
            .count()
    }
}

fn noon() -> DateTime {
    DateTime::new(2026, 11, 10, 15, 0, 0, 0).unwrap()
}

fn detected(now: DateTime) -> UtcStamp {
    UtcStamp::from(now.to_zoned(TimeZone::UTC).unwrap().timestamp())
}

/// The row the import stores for a line that carries a `^lib-` id.
fn imported_row(path: &str, text: &str, id: &str) -> liberado_outbox::TaskWrite {
    liberado_outbox::TaskWrite {
        id: id.into(),
        text: text.into(),
        status: liberado_outbox::STATUS_OPEN.into(),
        due_date: None,
        scheduled_date: None,
        done_date: None,
        priority: None,
        recurrence: None,
        source_note_path: path.into(),
        provenance: "test".into(),
        legacy_text_key: None,
        has_stable_id: true,
    }
}

fn resolve(outbox: &Outbox, when: UtcStamp, path: &str, text: &str) -> i64 {
    let row = NewReminder {
        idempotency_key: format!("hint-{}", when.unix_seconds()),
        channel: "webpush".into(),
        target: "sub:1".into(),
        title: "Due".into(),
        body: "body".into(),
        due_at: when,
        catch_up: false,
        kind: Some("task_due".into()),
        source: Some(OutboxSource::VaultNote {
            path: path.into(),
            label: "due".into(),
            text: text.into(),
        }),
    };
    let EnqueueOutcome::Inserted(id) = outbox.enqueue(&row, when).unwrap() else {
        panic!("duplicate hint");
    };
    outbox.try_resolve(id, RES_COMPLETED, when).unwrap();
    id
}

#[test]
fn a_plain_checkoff_logs_one_tick_row() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    assert!(world.rows().is_empty());
    world.write("Home.md", "- [x] Call dentist\n");
    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].precision, PRECISION_TICK);
    assert_eq!(rows[0].source, SOURCE_OBSIDIAN);
    assert_eq!(rows[0].task_text, "Call dentist");
    assert_eq!(rows[0].path, "Home.md");
    assert!(rows[0].outbox_id.is_none());
    assert_eq!(rows[0].completed_at, "2026-11-10T15:00:00Z");
}

#[test]
fn a_tasks_rollover_logs_one_row() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write(
        "Home.md",
        "- [x] Call dentist ✅ 2026-11-10\n- [ ] Call dentist\n",
    );
    world.run(noon());
    assert_eq!(world.rows().len(), 1);
    assert_eq!(world.rows()[0].done_date.as_deref(), Some("2026-11-10"));
    assert_eq!(world.rows()[0].precision, PRECISION_TICK);
}

/// A time of day beside a done date must not cost the done date.
///
/// TurboVault has no time field for a done marker, and a time beside one
/// leaves the trailing metadata section impure.
#[test]
fn a_done_date_with_a_time_of_day_still_reads_the_done_date() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write(
        "Home.md",
        "- [x] Call dentist ✅ 2026-11-10 09:00\n- [ ] Call dentist\n",
    );
    world.run(noon());
    assert_eq!(world.rows().len(), 1);
    assert_eq!(world.rows()[0].done_date.as_deref(), Some("2026-11-10"));
}

#[test]
fn a_recent_done_hint_supplies_tap_time_and_an_old_hint_does_not() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    let id = resolve(
        &world.outbox,
        detected(noon()) - SignedDuration::from_mins(10),
        "Home.md",
        "Call dentist",
    );
    world.write("Home.md", "- [x] Call dentist\n");
    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, SOURCE_LIBERADO);
    assert_eq!(rows[0].precision, PRECISION_TAP);
    assert_eq!(rows[0].outbox_id, Some(id));
    assert_eq!(rows[0].completed_at, "2026-11-10T14:50:00Z");

    let stale = World::new();
    stale.write("Home.md", "- [ ] Call dentist\n");
    stale.run(noon());
    resolve(
        &stale.outbox,
        detected(noon()) - SignedDuration::from_mins(16),
        "Home.md",
        "Call dentist",
    );
    stale.write("Home.md", "- [x] Call dentist\n");
    stale.run(noon());
    let rows = stale.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, SOURCE_OBSIDIAN);
    assert_eq!(rows[0].precision, PRECISION_TICK);
    assert!(rows[0].outbox_id.is_none());
}

#[test]
fn uncheck_voids_the_row_and_recheck_adds_a_new_live_row() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [x] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    assert_eq!(world.live(), 0);
    assert_eq!(world.rows().len(), 1);
    assert!(world.rows()[0].voided_at.is_some());
    world.write("Home.md", "- [x] Call dentist\n");
    world.run(noon());
    assert_eq!(world.live(), 1);
    assert_eq!(world.rows().len(), 2);
}

#[test]
fn deleting_a_checked_line_leaves_the_log_alone() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [x] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "No tasks.\n");
    world.run(noon());
    assert_eq!(world.live(), 1);
    assert!(world.rows()[0].voided_at.is_none());
}

#[test]
fn a_pasted_or_reworded_checked_line_logs_nothing() {
    let pasted = World::new();
    pasted.write("Home.md", "- [x] Already done\n");
    pasted.run(noon());
    assert!(pasted.rows().is_empty());
    assert_eq!(
        pasted
            .outbox
            .snapshot_counts("Home.md")
            .unwrap()
            .get("Already done")
            .map(|row| row.closed),
        Some(1)
    );

    let added = World::new();
    added.write("Home.md", "- [ ] Other\n");
    added.run(noon());
    added.write("Home.md", "- [ ] Other\n- [x] Pasted\n");
    added.run(noon());
    assert!(added.rows().is_empty());

    let reworded = World::new();
    reworded.write("Home.md", "- [ ] Alpha\n");
    reworded.run(noon());
    reworded.write("Home.md", "- [x] Beta\n");
    reworded.run(noon());
    assert!(reworded.rows().is_empty());
}

#[test]
fn the_first_sighting_seeds_the_snapshot_and_a_restart_does_not_add_rows() {
    let dir = tempfile::tempdir().unwrap();
    let vault = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("liberado.db");
    std::fs::write(vault.path().join("Home.md"), "- [ ] Call dentist\n").unwrap();
    {
        let outbox = Outbox::open(&db_path).unwrap();
        record_task_completions(vault.path(), &tick(noon()), &outbox).unwrap();
        assert!(outbox.list_completions(None, 10).unwrap().is_empty());
        assert_eq!(
            outbox
                .snapshot_counts("Home.md")
                .unwrap()
                .get("Call dentist")
                .map(|row| row.open),
            Some(1)
        );
    }
    {
        let outbox = Outbox::open(&db_path).unwrap();
        record_task_completions(vault.path(), &tick(noon()), &outbox).unwrap();
        assert!(outbox.list_completions(None, 10).unwrap().is_empty());
    }
    std::fs::write(vault.path().join("Home.md"), "- [x] Call dentist\n").unwrap();
    {
        let outbox = Outbox::open(&db_path).unwrap();
        record_task_completions(vault.path(), &tick(noon()), &outbox).unwrap();
        assert_eq!(outbox.list_completions(None, 10).unwrap().len(), 1);
    }
}

#[test]
fn an_earlier_done_date_uses_local_noon() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [x] Call dentist ✅ 2026-11-09\n");
    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].precision, PRECISION_DATE);
    assert_eq!(rows[0].done_date.as_deref(), Some("2026-11-09"));
    assert_eq!(rows[0].completed_at, "2026-11-09T12:00:00Z");
    assert_eq!(rows[0].local_date, "2026-11-09");
}

#[test]
fn two_identical_open_lines_log_one_row_when_one_is_checked() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n- [ ] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [x] Call dentist\n- [ ] Call dentist\n");
    world.run(noon());
    assert_eq!(world.rows().len(), 1);
}

#[test]
fn a_block_id_keeps_one_identity_when_the_text_changes() {
    let world = World::new();
    world.write("Home.md", "- [ ] Buy milk ^habit\n");
    world.run(noon());
    world.write("Home.md", "- [x] Buy oat milk ^habit\n");
    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_text, "^habit");
}

#[test]
fn the_global_filter_rejects_untagged_tasks() {
    let world = World::new();
    world.write(
        ".obsidian/plugins/obsidian-tasks-plugin/data.json",
        "{\"globalFilter\":\"#task\"}",
    );
    world.write("Home.md", "- [ ] Nope\n- [ ] Yes #task\n");
    world.run(noon());
    world.write("Home.md", "- [x] Nope\n- [x] Yes #task\n");
    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_text, "Yes");
}

#[test]
fn skipped_directories_are_not_logged() {
    let world = World::new();
    world.write("Notes/a.md", "- [ ] Visible\n");
    world.write("Legal/b.md", "- [ ] Hidden\n");
    world.write(".trash/c.md", "- [ ] Trashed\n");
    world.run(noon());
    world.write("Notes/a.md", "- [x] Visible\n");
    world.write("Legal/b.md", "- [x] Hidden\n");
    world.write(".trash/c.md", "- [x] Trashed\n");
    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, "Notes/a.md");
}

#[test]
fn a_second_tick_in_the_same_minute_does_not_duplicate_the_row() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [x] Call dentist\n");
    world.run(noon());
    world.run(noon());
    assert_eq!(world.rows().len(), 1);
}

#[test]
fn the_log_stays_off_until_both_switches_are_on() {
    let world = World::new();
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run_with(noon(), true, false);
    world.write("Home.md", "- [x] Call dentist\n");
    world.run_with(noon(), true, false);
    assert!(world.rows().is_empty());
    assert!(world.outbox.snapshot_counts("Home.md").unwrap().is_empty());

    let disabled = World::new();
    disabled.write("Home.md", "- [ ] Call dentist\n");
    disabled.run_with(noon(), false, true);
    disabled.write("Home.md", "- [x] Call dentist\n");
    disabled.run_with(noon(), false, true);
    assert!(disabled.rows().is_empty());
}

#[test]
fn a_checkbox_edit_does_not_change_the_task_row() {
    let world = World::new();
    let at = UtcStamp::from_civil_utc(2026, 12, 2, 18, 0, 0).unwrap();
    let task = liberado_outbox::TaskWrite {
        id: "lib-aabbccdd".into(),
        text: "Call dentist".into(),
        status: liberado_outbox::STATUS_OPEN.into(),
        due_date: Some("2026-12-01".into()),
        scheduled_date: None,
        done_date: None,
        priority: None,
        recurrence: None,
        source_note_path: "Home.md".into(),
        provenance: "test".into(),
        legacy_text_key: None,
        has_stable_id: true,
    };
    assert!(world.outbox.insert_task(&task, at).unwrap());
    world.write("Home.md", "- [ ] Call dentist\n");
    world.run(noon());
    world.write("Home.md", "- [x] Call dentist ✅ 2026-11-10\n");
    world.run(noon());
    let stored = world.outbox.get_task("lib-aabbccdd").unwrap().unwrap();
    assert_eq!(stored.status, liberado_outbox::STATUS_OPEN);
    assert_eq!(stored.text, "Call dentist");
    assert_eq!(stored.due_date.as_deref(), Some("2026-12-01"));
    assert!(stored.done_date.is_none());
    let events = world.outbox.list_task_events("lib-aabbccdd").unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, liberado_outbox::EVENT_CREATE);
}

#[test]
fn a_recurring_tap_row_is_not_logged_again_while_the_line_stays_open() {
    let world = World::new();
    let original = "- [ ] Call dentist 🔁 every day\n";
    world.write("Home.md", original);
    world.run(noon());
    let row = liberado_tap_completion("Home.md", "Call dentist", 9, detected(noon()), "UTC");
    assert!(world.outbox.insert_completion(&row).unwrap());
    world.run(noon());
    assert_eq!(world.rows().len(), 1);
    assert_eq!(world.rows()[0].outbox_id, Some(9));
    let text = std::fs::read_to_string(world.vault.path().join("Home.md")).unwrap();
    assert_eq!(text, original);
}

/// A failed row read applies no note, so the next tick still logs the checkoff.
///
/// The pass stores the fingerprint of the text it applied and the counts it saw
/// then. A pass that ran on no rows would store both, and the next tick would
/// skip the note as unchanged, so a checkoff made while the read failed would
/// never reach the log.
#[test]
fn a_failed_row_read_applies_no_note_and_the_next_tick_logs_the_checkoff() {
    let world = World::new();
    world.write(
        ".obsidian/plugins/obsidian-tasks-plugin/data.json",
        "{\"globalFilter\":\"#task\"}",
    );
    world.write("Home.md", "- [ ] Call dentist ^lib-aabbccdd\n");
    let at = UtcStamp::from_civil_utc(2026, 12, 2, 18, 0, 0).unwrap();
    assert!(
        world
            .outbox
            .insert_task(&imported_row("Home.md", "Call dentist", "lib-aabbccdd"), at)
            .unwrap()
    );

    world.run(noon());
    assert_eq!(
        world
            .outbox
            .snapshot_counts("Home.md")
            .unwrap()
            .get("^lib-aabbccdd")
            .map(|row| row.open),
        Some(1)
    );

    world.write("Home.md", "- [x] Call dentist ^lib-aabbccdd\n");
    world.run_failed_read(noon());

    assert!(world.rows().is_empty());
    assert_eq!(
        world
            .outbox
            .snapshot_counts("Home.md")
            .unwrap()
            .get("^lib-aabbccdd")
            .map(|row| row.open),
        Some(1)
    );

    world.run(noon());
    let rows = world.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].task_text, "^lib-aabbccdd");
    assert_eq!(rows[0].path, "Home.md");
}

fn tick(now: DateTime) -> ReminderTick {
    ReminderTick {
        now,
        settings: VaultRemindersConfig {
            enabled: true,
            completions: true,
            ..VaultRemindersConfig::default()
        },
        state_path: Path::new("fires.json").to_path_buf(),
        zone: "UTC".into(),
    }
}
