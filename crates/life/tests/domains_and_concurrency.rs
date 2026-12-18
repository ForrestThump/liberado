//! End-to-end domain, idempotency, persistence, and concurrency/TOCTOU tests for `liberado-life`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberado_common::WriteProvenance;
use liberado_config_loader::LifeConfig;
use liberado_life::{
    AppendDailyNoteRequest, ArchiveTaskRequest, CheckinHabitRequest, CompleteTaskRequest,
    CreateEventRequest, CreateReminderRequest, CreateTaskRequest, HabitHistoryQuery, LifeError,
    LifeService, ListEventsQuery, ListRemindersQuery, ListTasksQuery, ReopenTaskRequest,
    SnoozeReminderRequest, SnoozeTaskRequest, UpdateTaskRequest, dispatch_tool, store::CasDecision,
    tool_schemas,
};
use liberado_outbox::{EVENT_COMPLETE, EVENT_CREATE, EVENT_EDIT, Outbox};
use liberado_vault::Vault;
use serde_json::json;
use tempfile::TempDir;

async fn setup() -> (TempDir, Arc<LifeService>) {
    let dir = TempDir::new().unwrap();
    let vault = Vault::open("life-test", dir.path().join("vault"))
        .await
        .unwrap();
    let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
    let svc = Arc::new(LifeService::new(
        vault,
        Some(outbox),
        LifeConfig::default(),
        "America/Chicago",
    ));
    (dir, svc)
}

#[tokio::test]
async fn tasks_stable_ids_survive_edits_above_and_support_snooze_and_complete() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("life-mcp", "test-run");

    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "Pay water bill".into(),
                due_date: Some("2026-12-01".into()),
                scheduled_date: None,
                priority: Some("high".into()),
                note_path: None,
                idempotency_key: Some("water-bill-dec".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(created.created);
    assert!(created.task.has_stable_id);
    assert!(created.task.id.starts_with("lib-"));
    assert_eq!(created.task.priority.as_deref(), Some("high"));
    let inbox = dir.path().join("vault/Tasks/Inbox.md");
    assert!(
        !inbox.exists(),
        "create stores the task in SQLite and does not write the inbox note"
    );

    // Retry with the same idempotency key does not duplicate the task.
    let retry = svc
        .create_task(
            &CreateTaskRequest {
                text: "Pay water bill".into(),
                due_date: Some("2026-12-01".into()),
                scheduled_date: None,
                priority: Some("high".into()),
                note_path: None,
                idempotency_key: Some("water-bill-dec".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(!retry.created);
    assert_eq!(retry.task.id, created.task.id);

    // An Obsidian edit of a note is not a second record. The row stays put.
    std::fs::create_dir_all(inbox.parent().unwrap()).unwrap();
    std::fs::write(
        &inbox,
        format!(
            "- [x] Pay the water bill ✅ 2026-01-01 ^{}\n",
            created.task.id
        ),
    )
    .unwrap();

    let snoozed = svc
        .snooze_task(
            &created.task.id,
            &SnoozeTaskRequest {
                due_date: "2026-12-05".into(),
                note_path: None,
            },
            &prov,
        )
        .await
        .unwrap();
    assert_eq!(snoozed.due_date, "2026-12-05");
    assert_eq!(snoozed.id, created.task.id);
    let note_after_snooze = std::fs::read_to_string(&inbox).unwrap();
    assert!(note_after_snooze.contains("Pay the water bill"));
    assert!(!note_after_snooze.contains("2026-12-05"));

    let done = svc
        .complete_task(&created.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(!done.already_completed);
    assert!(!done.recurring);
    assert_eq!(
        std::fs::read_to_string(&inbox).unwrap(),
        note_after_snooze,
        "complete does not rewrite the note"
    );

    let done_again = svc
        .complete_task(&created.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(done_again.already_completed);

    let open = svc
        .list_tasks(&ListTasksQuery {
            status: Some("open".into()),
            note_path: None,
            limit: None,
            offset: None,
        })
        .await
        .unwrap();
    assert!(open.is_empty());
    let listed = svc
        .list_tasks(&ListTasksQuery {
            status: Some("done".into()),
            note_path: None,
            limit: None,
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].text, "Pay water bill");
    assert_eq!(listed[0].due_date.as_deref(), Some("2026-12-05"));

    let task_id = created.task.id.clone();
    drop(svc);
    let reopened = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let stored = reopened.get_task(&task_id).unwrap().unwrap();
    assert_eq!(stored.status, "done");
    assert_eq!(stored.text, "Pay water bill");
}

#[tokio::test]
async fn create_task_stores_markdown_markers_whole_and_fields_without_a_note() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();
    for (key, text) in [
        ("hash", "Email Sam #2 about the deck"),
        ("due", "Book room 📅 tomorrow at noon"),
        ("block", "Review the outline ^revised"),
        ("repeat", "Plan the rewrite 🔁 notes"),
    ] {
        let created = svc
            .create_task(
                &CreateTaskRequest {
                    text: text.into(),
                    due_date: Some("2026-12-10".into()),
                    scheduled_date: Some("2026-12-03".into()),
                    priority: Some("HIGH".into()),
                    note_path: None,
                    idempotency_key: Some(key.into()),
                },
                &prov,
            )
            .await
            .unwrap();
        assert_eq!(created.task.text, text);
        assert_eq!(created.task.due_date.as_deref(), Some("2026-12-10"));
        assert_eq!(created.task.scheduled_date.as_deref(), Some("2026-12-03"));
        assert_eq!(created.task.priority.as_deref(), Some("high"));
        assert_eq!(created.task.status, "open");
        assert!(created.task.has_stable_id);
    }
    assert!(!dir.path().join("vault/Tasks/Inbox.md").exists());
}

#[tokio::test]
async fn update_task_changes_fields_clears_them_and_records_provenance() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("life-mcp", "grok-bot");
    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "Draft report".into(),
                due_date: Some("2026-12-01".into()),
                scheduled_date: Some("2026-11-30".into()),
                priority: Some("high".into()),
                note_path: None,
                idempotency_key: Some("draft-report".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let id = created.task.id.clone();
    let inbox = dir.path().join("vault/Tasks/Inbox.md");

    let updated = svc
        .update_task(
            &id,
            &UpdateTaskRequest {
                text: Some("  Draft final report  ".into()),
                due_date: Some(Some("2026-12-08".into())),
                scheduled_date: Some(Some("2026-12-02".into())),
                priority: Some(Some("medium".into())),
                note_path: None,
            },
            &prov,
        )
        .await
        .unwrap();
    assert_eq!(updated.task.text, "Draft final report");
    assert_eq!(updated.task.due_date.as_deref(), Some("2026-12-08"));
    assert_eq!(updated.task.scheduled_date.as_deref(), Some("2026-12-02"));
    assert_eq!(updated.task.priority.as_deref(), Some("medium"));
    assert!(!inbox.exists(), "update does not write the inbox note");

    let cleared = svc
        .update_task(
            &id,
            &UpdateTaskRequest {
                due_date: Some(None),
                scheduled_date: Some(Some("   ".into())),
                priority: Some(Some("normal".into())),
                ..UpdateTaskRequest::default()
            },
            &prov,
        )
        .await
        .unwrap();
    assert_eq!(cleared.task.text, "Draft final report");
    assert!(cleared.task.due_date.is_none());
    assert!(cleared.task.scheduled_date.is_none());
    assert!(cleared.task.priority.is_none());

    let untouched = svc
        .update_task(
            &id,
            &UpdateTaskRequest {
                text: Some("Only text".into()),
                ..UpdateTaskRequest::default()
            },
            &prov,
        )
        .await
        .unwrap();
    assert_eq!(untouched.task.text, "Only text");
    assert!(untouched.task.due_date.is_none());
    assert!(untouched.task.scheduled_date.is_none());
    assert!(untouched.task.priority.is_none());

    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let events = outbox.list_task_events(&id).unwrap();
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![EVENT_CREATE, EVENT_EDIT, EVENT_EDIT, EVENT_EDIT]
    );
    let last = events.last().unwrap();
    assert!(last.provenance.contains("life-mcp"));
    assert!(last.provenance.contains("grok-bot"));
    assert!(last.due_date.is_none());
    let row = outbox.get_task(&id).unwrap().unwrap();
    assert_eq!(row.text, "Only text");
    assert!(row.provenance.contains("grok-bot"));
}

#[tokio::test]
async fn update_task_validates_requests_and_hides_missing_or_archived_rows() {
    let (_dir, svc) = setup().await;
    let prov = WriteProvenance::human();
    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "Trim the hedge".into(),
                due_date: None,
                scheduled_date: None,
                priority: None,
                note_path: Some("Projects/Garden.md".into()),
                idempotency_key: Some("hedge".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let id = created.task.id.clone();

    for req in [
        UpdateTaskRequest::default(),
        UpdateTaskRequest {
            text: Some("   ".into()),
            ..UpdateTaskRequest::default()
        },
        UpdateTaskRequest {
            due_date: Some(Some("2026-13-01".into())),
            ..UpdateTaskRequest::default()
        },
        UpdateTaskRequest {
            priority: Some(Some("urgent".into())),
            ..UpdateTaskRequest::default()
        },
    ] {
        let err = svc.update_task(&id, &req, &prov).await.unwrap_err();
        assert!(matches!(err, LifeError::BadRequest(_)));
    }
    let missing = svc
        .update_task(
            "lib-missing99",
            &UpdateTaskRequest {
                text: Some("Changed".into()),
                ..UpdateTaskRequest::default()
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(missing, LifeError::NotFound(_)));
    let wrong_note = svc
        .update_task(
            &id,
            &UpdateTaskRequest {
                text: Some("Changed".into()),
                note_path: Some("Notes/Other.md".into()),
                ..UpdateTaskRequest::default()
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(wrong_note, LifeError::NotFound(_)));

    svc.archive_task(&id, &ArchiveTaskRequest::default(), &prov)
        .await
        .unwrap();
    let archived = svc
        .update_task(
            &id,
            &UpdateTaskRequest {
                text: Some("Changed".into()),
                ..UpdateTaskRequest::default()
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(archived, LifeError::NotFound(_)));
}

#[tokio::test]
async fn reopen_clears_a_done_task_and_a_second_call_is_already_open() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("life-mcp", "test-run");
    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "Return the book".into(),
                due_date: Some("2026-12-04".into()),
                scheduled_date: None,
                priority: None,
                note_path: None,
                idempotency_key: Some("return-book".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let id = created.task.id.clone();
    let inbox = dir.path().join("vault/Tasks/Inbox.md");

    let open_again = svc
        .reopen_task(&id, &ReopenTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(open_again.already_open);
    assert_eq!(open_again.id, id);
    assert_eq!(open_again.note_path, "Tasks/Inbox.md");

    let done = svc
        .complete_task(&id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(!done.already_completed);

    let reopened = svc
        .reopen_task(&id, &ReopenTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(!reopened.already_open);
    assert_eq!(reopened.note_path, "Tasks/Inbox.md");

    let second = svc
        .reopen_task(&id, &ReopenTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(second.already_open);

    let missing = svc
        .reopen_task("lib-missing99", &ReopenTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(missing, LifeError::NotFound(_)));
    let wrong_note = svc
        .reopen_task(
            &id,
            &ReopenTaskRequest {
                note_path: Some("Notes/Other.md".into()),
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(wrong_note, LifeError::NotFound(_)));
    let bad_id = svc
        .reopen_task("bad id", &ReopenTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(bad_id, LifeError::BadRequest(_)));

    assert!(!inbox.exists(), "reopen does not write the inbox note");
    let listed = svc
        .list_tasks(&ListTasksQuery {
            status: Some("open".into()),
            note_path: None,
            limit: None,
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert!(listed[0].done_date.is_none());

    drop(svc);
    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let row = outbox.get_task(&id).unwrap().unwrap();
    assert_eq!(row.status, "open");
    assert!(row.done_date.is_none());
    let events = outbox.list_task_events(&id).unwrap();
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, vec!["create", "complete", "void"]);
    let voided = events.last().unwrap();
    assert!(voided.provenance.contains("life-mcp"));
    assert!(voided.provenance.contains("test-run"));
}

#[tokio::test]
async fn archive_hides_the_task_and_a_second_call_is_already_archived() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("life-mcp", "test-run");
    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "File the receipt".into(),
                due_date: Some("2026-12-04".into()),
                scheduled_date: None,
                priority: None,
                note_path: None,
                idempotency_key: Some("file-receipt".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let id = created.task.id.clone();
    let kept = svc
        .create_task(
            &CreateTaskRequest {
                text: "Keep this open".into(),
                due_date: None,
                scheduled_date: None,
                priority: None,
                note_path: None,
                idempotency_key: Some("keep-open".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let inbox = dir.path().join("vault/Tasks/Inbox.md");

    let first = svc
        .archive_task(&id, &ArchiveTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(!first.already_archived);
    assert_eq!(first.id, id);
    assert_eq!(first.note_path, "Tasks/Inbox.md");
    let second = svc
        .archive_task(&id, &ArchiveTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(second.already_archived);

    let missing = svc
        .archive_task("lib-missing99", &ArchiveTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(missing, LifeError::NotFound(_)));
    let wrong_note = svc
        .archive_task(
            &id,
            &ArchiveTaskRequest {
                note_path: Some("Notes/Other.md".into()),
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(wrong_note, LifeError::NotFound(_)));
    let bad_id = svc
        .archive_task("bad id", &ArchiveTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(bad_id, LifeError::BadRequest(_)));
    let bad_filter = svc
        .list_tasks(&ListTasksQuery {
            status: Some("archived".into()),
            note_path: None,
            limit: None,
            offset: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(bad_filter, LifeError::BadRequest(_)));

    for status in ["open", "all"] {
        let listed = svc
            .list_tasks(&ListTasksQuery {
                status: Some(status.into()),
                note_path: None,
                limit: None,
                offset: None,
            })
            .await
            .unwrap();
        assert!(listed.iter().all(|task| task.id != id));
        assert!(listed.iter().any(|task| task.id == kept.task.id));
    }
    let done = svc
        .list_tasks(&ListTasksQuery {
            status: Some("done".into()),
            note_path: None,
            limit: None,
            offset: None,
        })
        .await
        .unwrap();
    assert!(done.is_empty());
    let complete = svc
        .complete_task(&id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(complete, LifeError::NotFound(_)));
    let snooze = svc
        .snooze_task(
            &id,
            &SnoozeTaskRequest {
                due_date: "2026-12-20".into(),
                note_path: None,
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(snooze, LifeError::NotFound(_)));
    let reopen = svc
        .reopen_task(&id, &ReopenTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(reopen, LifeError::NotFound(_)));
    assert!(!inbox.exists(), "archive does not write the inbox note");

    drop(svc);
    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let row = outbox.get_task(&id).unwrap().unwrap();
    assert_eq!(row.status, "archived");
    assert_eq!(row.due_date.as_deref(), Some("2026-12-04"));
    let events = outbox.list_task_events(&id).unwrap();
    let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, vec!["create", "archive"]);
    let archived = events.last().unwrap();
    assert!(archived.provenance.contains("life-mcp"));
    assert!(archived.provenance.contains("test-run"));
}

#[tokio::test]
async fn reminders_create_list_snooze_and_survive_reopen() {
    let (dir, svc) = setup().await;

    let created = svc
        .create_reminder(&CreateReminderRequest {
            title: "Take vitamins".into(),
            body: "With breakfast".into(),
            due_at: "2026-12-01T14:00:00Z".into(),
            channel: Some("telegram".into()),
            target: None,
            idempotency_key: Some("vitamins-1".into()),
        })
        .unwrap();
    assert!(created.created);
    let id = created.id.expect("inserted id");

    // Duplicate idempotency key is deduped.
    let dup = svc
        .create_reminder(&CreateReminderRequest {
            title: "Take vitamins".into(),
            body: "With breakfast".into(),
            due_at: "2026-12-01T14:00:00Z".into(),
            channel: Some("telegram".into()),
            target: None,
            idempotency_key: Some("vitamins-1".into()),
        })
        .unwrap();
    assert!(!dup.created);

    // Invalid channel is rejected.
    let bad = svc.create_reminder(&CreateReminderRequest {
        title: "Bad".into(),
        body: String::new(),
        due_at: "2026-12-01T14:00:00Z".into(),
        channel: Some("carrier-pigeon".into()),
        target: None,
        idempotency_key: None,
    });
    assert!(matches!(bad, Err(LifeError::BadRequest(_))));

    // Snooze creates a durable follow-up row.
    let snoozed = svc
        .snooze_reminder(id, &SnoozeReminderRequest { minutes: 30 })
        .unwrap();
    assert!(snoozed.follow_up_id > id);

    // Reopen fresh service on same DB to simulate daemon restart.
    let reopened_vault = Vault::open("life-test-2", dir.path().join("vault"))
        .await
        .unwrap();
    let reopened_outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
    let svc2 = LifeService::new(
        reopened_vault,
        Some(reopened_outbox),
        LifeConfig::default(),
        "America/Chicago",
    );
    let list = svc2
        .list_reminders(&ListRemindersQuery {
            status: Some("all".into()),
            limit: Some(20),
        })
        .unwrap();
    assert!(list.reminders.len() >= 2);
}

#[tokio::test]
async fn habits_checkin_is_idempotent_and_computes_streaks() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();

    for (day, note) in [
        ("2026-11-25", None),
        ("2026-11-27", Some("20m")),
        ("2026-11-28", Some("25m")),
        ("2026-11-29", Some("30m")),
    ] {
        let res = svc
            .checkin_habit(
                &CheckinHabitRequest {
                    habit: "Morning Walk".into(),
                    date: Some(day.into()),
                    note: note.map(str::to_string),
                },
                &prov,
            )
            .await
            .unwrap();
        assert!(!res.already_checked_in);
    }

    // Re-checking in on the same date is idempotent.
    let again = svc
        .checkin_habit(
            &CheckinHabitRequest {
                habit: "Morning Walk".into(),
                date: Some("2026-11-29".into()),
                note: Some("30m".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(again.already_checked_in);

    let list = svc.list_habits(Some("2026-11-29")).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].habit, "Morning Walk");
    assert_eq!(list[0].current_streak, 3);
    assert_eq!(list[0].longest_streak, 3);
    assert!(list[0].checked_in_today);
    assert_eq!(list[0].total_checkins, 4);

    drop(svc);
    let reopened_vault = Vault::open("life-test-habits", dir.path().join("vault"))
        .await
        .unwrap();
    let reopened = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
    let svc2 = LifeService::new(
        reopened_vault,
        Some(reopened),
        LifeConfig::default(),
        "America/Chicago",
    );
    let kept = svc2.list_habits(Some("2026-11-29")).await.unwrap();
    assert_eq!(kept[0].current_streak, 3);
    assert_eq!(kept[0].total_checkins, 4);
}

#[tokio::test]
async fn streak_counts_yesterday_and_keeps_the_longer_run() {
    let (_dir, svc) = setup().await;
    let prov = WriteProvenance::human();
    for day in ["2026-11-25", "2026-11-26", "2026-11-27", "2026-11-29"] {
        svc.checkin_habit(
            &CheckinHabitRequest {
                habit: "Read".into(),
                date: Some(day.into()),
                note: None,
            },
            &prov,
        )
        .await
        .unwrap();
    }

    let on_gap = svc.list_habits(Some("2026-11-29")).await.unwrap();
    assert_eq!(on_gap[0].current_streak, 1);
    assert_eq!(on_gap[0].longest_streak, 3);
    assert!(on_gap[0].checked_in_today);

    let on_next = svc.list_habits(Some("2026-11-30")).await.unwrap();
    assert_eq!(on_next[0].current_streak, 1);
    assert!(!on_next[0].checked_in_today);
    assert_eq!(on_next[0].total_checkins, 4);
}

#[tokio::test]
async fn habit_history_returns_completion_days_for_one_habit() {
    let (_dir, svc) = setup().await;
    let prov = WriteProvenance::human();
    svc.create_task(
        &CreateTaskRequest {
            text: "Stretch".into(),
            due_date: None,
            scheduled_date: None,
            priority: None,
            note_path: None,
            idempotency_key: None,
        },
        &prov,
    )
    .await
    .unwrap();
    for (day, note) in [("2026-12-03", Some("short")), ("2026-12-01", None)] {
        svc.checkin_habit(
            &CheckinHabitRequest {
                habit: "Stretch".into(),
                date: Some(day.into()),
                note: note.map(str::to_string),
            },
            &prov,
        )
        .await
        .unwrap();
    }

    let history = svc
        .habit_history(&HabitHistoryQuery {
            habit: Some("stretch".into()),
            from: Some("2026-12-01".into()),
            to: Some("2026-12-03".into()),
        })
        .await
        .unwrap();
    assert_eq!(history.habit, "Stretch");
    assert_eq!(history.completions.len(), 2);
    assert_eq!(history.completions[0].date, "2026-12-01");
    assert!(history.completions[0].note.is_none());
    assert_eq!(history.completions[1].note.as_deref(), Some("short"));
    assert!(history.completions[1].recorded_at.contains('T'));

    let missing = svc
        .habit_history(&HabitHistoryQuery {
            habit: Some("Missing".into()),
            from: None,
            to: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(missing, LifeError::NotFound(_)));
}

#[tokio::test]
async fn events_and_daily_note_round_trip() {
    let (_dir, svc) = setup().await;
    let prov = WriteProvenance::human();

    let created = svc
        .create_event(
            &CreateEventRequest {
                title: "Dentist Appointment".into(),
                date: "2026-12-03".into(),
                end_date: None,
                start_time: Some("09:30".into()),
                end_time: Some("10:30".into()),
                all_day: Some(false),
                notes: Some("Bring insurance card".into()),
                idempotency_key: Some("dentist-dec3".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(created.created);
    assert!(created.event.note_path.starts_with("calendar/2026-12-03-"));

    let retry = svc
        .create_event(
            &CreateEventRequest {
                title: "Dentist Appointment".into(),
                date: "2026-12-03".into(),
                end_date: None,
                start_time: Some("09:30".into()),
                end_time: Some("10:30".into()),
                all_day: Some(false),
                notes: Some("Bring insurance card".into()),
                idempotency_key: Some("dentist-dec3".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(!retry.created);

    let events = svc
        .list_events(&ListEventsQuery {
            from_date: Some("2026-12-01".into()),
            days: Some(7),
        })
        .await
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].title, "Dentist Appointment");
    assert_eq!(events[0].start_time.as_deref(), Some("09:30"));

    // Daily note absent -> append -> append under heading -> idempotent retry -> read back.
    let empty = svc.read_daily_note(Some("2026-11-29")).await.unwrap();
    assert!(!empty.exists);
    assert_eq!(empty.path, "Journal/2026/11/29.md");

    let a1 = svc
        .append_daily_note(
            &AppendDailyNoteRequest {
                text: "- Slept 8 hours".into(),
                date: Some("2026-11-29".into()),
                heading: Some("Log".into()),
                idempotency_key: Some("sleep-29".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(a1.appended);

    let a1_dup = svc
        .append_daily_note(
            &AppendDailyNoteRequest {
                text: "- Slept 8 hours".into(),
                date: Some("2026-11-29".into()),
                heading: Some("Log".into()),
                idempotency_key: Some("sleep-29".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(!a1_dup.appended);

    let note = svc.read_daily_note(Some("2026-11-29")).await.unwrap();
    assert!(note.exists);
    assert!(note.content.contains("## Log"));
    assert!(note.content.contains("- Slept 8 hours"));
}

#[tokio::test]
async fn parallel_same_note_writes_and_external_cas_conflict_never_lose_data() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("life-mcp", "parallel-test");

    // Fire 12 concurrent task creates. They share one database, not one note.
    let mut handles = Vec::new();
    for i in 0..12 {
        let svc_clone = svc.clone();
        let prov_clone = prov.clone();
        handles.push(tokio::spawn(async move {
            svc_clone
                .create_task(
                    &CreateTaskRequest {
                        text: format!("Parallel task #{i}"),
                        due_date: None,
                        scheduled_date: None,
                        priority: None,
                        note_path: None,
                        idempotency_key: Some(format!("parallel-{i}")),
                    },
                    &prov_clone,
                )
                .await
                .unwrap()
        }));
    }
    for h in handles {
        let res = h.await.unwrap();
        assert!(res.created);
    }

    let tasks = svc
        .list_tasks(&ListTasksQuery {
            status: Some("open".into()),
            note_path: Some("Tasks/Inbox.md".into()),
            limit: Some(50),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(tasks.len(), 12, "all 12 parallel creates must survive");

    // Note CAS still protects event and daily-note writes. Task create and a habit
    // check-in write SQLite and do not create a note, so this check starts from an
    // empty note directory.
    let inbox_fs = dir.path().join("vault/Tasks/Inbox.md");
    std::fs::create_dir_all(inbox_fs.parent().unwrap()).unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_inner = attempts.clone();
    svc.update_note_cas("Tasks/Inbox.md", &prov, move |current| {
        let attempt = attempts_inner.fetch_add(1, Ordering::SeqCst) + 1;
        let base = current.unwrap_or_default();
        if attempt == 1 {
            // External Obsidian save sneaks in before our CAS commit.
            std::fs::write(&inbox_fs, format!("{base}- [ ] Obsidian external edit\n")).unwrap();
        }
        Ok(CasDecision::Write {
            content: format!("{base}- [ ] Liberado CAS write\n"),
            value: (),
        })
    })
    .await
    .unwrap();

    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "CAS conflict on attempt 1 must trigger re-read and clean merge on attempt 2"
    );
    let final_text = std::fs::read_to_string(dir.path().join("vault/Tasks/Inbox.md")).unwrap();
    assert!(
        final_text.contains("Obsidian external edit"),
        "external Obsidian edit must NOT be clobbered"
    );
    assert!(
        final_text.contains("Liberado CAS write"),
        "retried Liberado write must land cleanly"
    );
}

#[tokio::test]
async fn mcp_dispatch_exposes_all_20_tools_and_executes_round_trip() {
    let (_dir, svc) = setup().await;
    assert_eq!(tool_schemas().len(), 22);

    let prov = WriteProvenance::agent("life-mcp", "grok-bot");
    let out = dispatch_tool(
        &svc,
        "life_create_task",
        json!({ "text": "MCP task", "due_date": "2026-12-10" }),
        &prov,
    )
    .await
    .unwrap();
    let id = out["task"]["id"].as_str().unwrap().to_string();

    let listed = dispatch_tool(&svc, "life_list_tasks", json!({}), &prov)
        .await
        .unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], id);
}

#[tokio::test]
async fn habit_checkin_leaves_the_markdown_note_untouched() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();

    let habits_path = dir.path().join("vault/Life/Habits/Habits.md");
    std::fs::create_dir_all(habits_path.parent().unwrap()).unwrap();
    let original = concat!(
        "---\ntags: [daily, habits]\n---\n",
        "# My Personal Habit Log\n\n",
        "Keep moving every day.\n\n",
        "## Morning Walk\n",
        "Walk at least 20 minutes.\n",
        "- 2026-11-28 ✅ brisk loop\n",
        "- 2026-11-30 planned trail\n",
        "- [ ] 2026-12-01 scheduled walk\n",
    );
    std::fs::write(&habits_path, original).unwrap();

    let before = svc.list_habits(Some("2026-11-29")).await.unwrap();
    assert!(before.is_empty());

    let res = svc
        .checkin_habit(
            &CheckinHabitRequest {
                habit: "Morning Walk".into(),
                date: Some("2026-11-29".into()),
                note: Some("sunny".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(!res.already_checked_in);
    assert_eq!(res.status.total_checkins, 1);

    let updated = std::fs::read_to_string(&habits_path).unwrap();
    assert_eq!(updated, original);

    let list = svc.list_habits(Some("2026-11-29")).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].total_checkins, 1);
    assert_eq!(list[0].recent_dates, vec!["2026-11-29".to_string()]);
}

#[tokio::test]
async fn recurring_task_completions_keep_every_row_and_require_outbox() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();

    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "Water plants 🔁 every week".into(),
                due_date: Some("2026-12-01".into()),
                scheduled_date: None,
                priority: None,
                note_path: None,
                idempotency_key: Some("plants-rec".into()),
            },
            &prov,
        )
        .await
        .unwrap();

    let first = svc
        .complete_task(&created.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    let second = svc
        .complete_task(&created.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(first.recurring && second.recurring);

    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let row = outbox.get_task(&created.task.id).unwrap().unwrap();
    assert_eq!(row.status, "open");
    assert!(row.done_date.is_none());
    assert!(row.recurrence.is_some());
    let completes = outbox
        .list_task_events(&created.task.id)
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == "complete")
        .count();
    assert_eq!(completes, 2, "every recurring completion appends an event");
    assert!(!dir.path().join("vault/Tasks/Inbox.md").exists());

    let vault_only = Vault::open("no-outbox", dir.path().join("vault"))
        .await
        .unwrap();
    let no_outbox_svc =
        LifeService::new(vault_only, None, LifeConfig::default(), "America/Chicago");
    let err = no_outbox_svc
        .complete_task(&created.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap_err();
    assert!(matches!(err, LifeError::Unavailable(_)));
}

#[tokio::test]
async fn same_task_idempotency_key_in_two_notes_creates_distinct_block_ids() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();

    let a = svc
        .create_task(
            &CreateTaskRequest {
                text: "Alpha review".into(),
                due_date: Some("2026-12-01".into()),
                scheduled_date: None,
                priority: None,
                note_path: Some("Projects/Alpha.md".into()),
                idempotency_key: Some("weekly-review".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let b = svc
        .create_task(
            &CreateTaskRequest {
                text: "Beta review".into(),
                due_date: Some("2026-12-01".into()),
                scheduled_date: None,
                priority: None,
                note_path: Some("Projects/Beta.md".into()),
                idempotency_key: Some("weekly-review".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert_ne!(
        a.task.id, b.task.id,
        "distinct notes must not collide on block ID"
    );
    assert!(!dir.path().join("vault/Projects/Alpha.md").exists());
    let wrong_note = svc
        .complete_task(
            &b.task.id,
            &CompleteTaskRequest {
                note_path: Some("Projects/Alpha.md".into()),
            },
            &prov,
        )
        .await
        .unwrap_err();
    assert!(matches!(wrong_note, LifeError::NotFound(_)));

    let done_b = svc
        .complete_task(&b.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert_eq!(done_b.note_path, "Projects/Beta.md");
}

#[tokio::test]
async fn events_stay_scoped_to_calendar_dir_and_idempotent_retry_returns_stored_values() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();

    let blog_path = dir.path().join("vault/Journal/2026-12-02-note.md");
    std::fs::create_dir_all(blog_path.parent().unwrap()).unwrap();
    std::fs::write(
        &blog_path,
        "---\ntitle: Daily Reflection\ndate: 2026-12-02\n---\nNot a calendar event.\n",
    )
    .unwrap();

    let created = svc
        .create_event(
            &CreateEventRequest {
                title: "Sync".into(),
                date: "2026-12-02".into(),
                end_date: Some("2026-12-02".into()),
                start_time: Some("09:00".into()),
                end_time: Some("10:00".into()),
                all_day: Some(false),
                notes: None,
                idempotency_key: Some("sync-key".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(created.created);

    let retry = svc
        .create_event(
            &CreateEventRequest {
                title: "Sync".into(),
                date: "2026-12-02".into(),
                end_date: Some("2026-12-03".into()),
                start_time: Some("14:00".into()),
                end_time: Some("15:00".into()),
                all_day: Some(false),
                notes: None,
                idempotency_key: Some("sync-key".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    assert!(!retry.created);
    assert_eq!(retry.event.start_time.as_deref(), Some("09:00"));
    assert_eq!(retry.event.end_time.as_deref(), Some("10:00"));
    assert_eq!(retry.event.end_date, "2026-12-02");

    let listed = svc
        .list_events(&ListEventsQuery {
            from_date: Some("2026-12-01".into()),
            days: Some(5),
        })
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Sync");
}

#[tokio::test]
async fn reminders_filter_open_before_limit_and_webpush_validates_and_fans_out() {
    let (dir, svc) = setup().await;
    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();

    let no_sub = svc.create_reminder(&CreateReminderRequest {
        title: "No device".into(),
        body: String::new(),
        due_at: "2026-12-01T14:00:00Z".into(),
        channel: Some("webpush".into()),
        target: None,
        idempotency_key: Some("wp-none".into()),
    });
    assert!(matches!(no_sub, Err(LifeError::Unavailable(_))));

    let now = liberado_common::UtcStamp::now();
    let p256dh =
        "BAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQ";
    let auth = "AQEBAQEBAQEBAQEBAQEBAQ";
    outbox
        .upsert_subscription(
            &liberado_outbox::NewSubscription {
                endpoint: "https://push.example/dev-1".into(),
                p256dh: p256dh.into(),
                auth: auth.into(),
                label: "phone".into(),
            },
            now,
        )
        .unwrap();
    outbox
        .upsert_subscription(
            &liberado_outbox::NewSubscription {
                endpoint: "https://push.example/dev-2".into(),
                p256dh: p256dh.into(),
                auth: auth.into(),
                label: "laptop".into(),
            },
            now,
        )
        .unwrap();

    let fanned = svc
        .create_reminder(&CreateReminderRequest {
            title: "Stretch".into(),
            body: String::new(),
            due_at: "2026-12-01T15:00:00Z".into(),
            channel: Some("webpush".into()),
            target: None,
            idempotency_key: Some("stretch-1".into()),
        })
        .unwrap();
    assert!(fanned.created);
    let open = svc
        .list_reminders(&ListRemindersQuery {
            status: Some("pending".into()),
            limit: Some(10),
        })
        .unwrap();
    assert_eq!(
        open.reminders.len(),
        2,
        "must fan out to both WebPush subscriptions"
    );

    let dead_id = match outbox
        .enqueue(
            &liberado_outbox::NewReminder {
                idempotency_key: "dead-old".into(),
                channel: "telegram".into(),
                target: "reminder".into(),
                title: "Old failed".into(),
                body: String::new(),
                due_at: now - liberado_common::duration_days(2),
                catch_up: false,
                kind: Some(liberado_outbox::REMINDER.into()),
                source: None,
            },
            now - liberado_common::duration_days(2),
        )
        .unwrap()
    {
        liberado_outbox::EnqueueOutcome::Inserted(id) => id,
        liberado_outbox::EnqueueOutcome::Duplicate => unreachable!(),
    };
    outbox.mark_dead(&[dead_id], "boom", now).unwrap();

    let limited = svc
        .list_reminders(&ListRemindersQuery {
            status: Some("pending".into()),
            limit: Some(1),
        })
        .unwrap();
    assert_eq!(limited.reminders.len(), 1);
    assert_eq!(limited.reminders[0].title, "Stretch");
}

#[tokio::test]
async fn import_keeps_lib_ids_leaves_untagged_notes_and_ignores_a_later_edit() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(
        &vault,
        "Tasks/Inbox.md",
        concat!(
            "# Inbox\n\n",
            "- [ ] Pay water 📅 2026-12-01 ^lib-abc12345\n",
            "- [ ] Call dentist\n",
            "- [x] File taxes ✅ 2026-11-01\n",
            "not a task\n",
        ),
    );
    write_note(
        &vault,
        "Tasks/Later.md",
        "- [ ] Pay water 📅 2026-12-09 ^lib-abc12345\n",
    );
    write_note(&vault, "Archive/Old.md", "- [ ] Hidden archive task\n");
    let before = std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap();

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 3);
    assert_eq!(first.failed, 1);
    assert_eq!(first.skipped, 0);
    assert_eq!(first.updated, 0);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        before
    );
    // The line that failed carries no `#task` tag, so the note is left alone.
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Later.md")).unwrap(),
        "- [ ] Pay water 📅 2026-12-09 ^lib-abc12345\n"
    );

    let tasks = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: None,
            limit: Some(20),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(tasks.len(), 3);
    let pay = tasks.iter().find(|task| task.text == "Pay water").unwrap();
    assert_eq!(pay.id, "lib-abc12345");
    assert!(pay.has_stable_id);
    assert_eq!(pay.status, "open");
    assert_eq!(pay.due_date.as_deref(), Some("2026-12-01"));
    assert_eq!(pay.note_path, "Tasks/Inbox.md");
    let dentist = tasks
        .iter()
        .find(|task| task.text == "Call dentist")
        .unwrap();
    assert!(!dentist.has_stable_id);
    assert!(dentist.id.starts_with("line-"));
    let taxes = tasks.iter().find(|task| task.text == "File taxes").unwrap();
    assert_eq!(taxes.status, "done");
    assert_eq!(taxes.done_date.as_deref(), Some("2026-11-01"));
    assert!(tasks.iter().all(|task| task.text != "Hidden archive task"));

    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let stored = outbox.get_task(&dentist.id).unwrap().unwrap();
    assert_eq!(stored.legacy_text_key.as_deref(), Some("Call dentist"));

    let second = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 3);
    assert_eq!(second.failed, 1);
    // The second run fails the same line again and writes nothing.
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Later.md")).unwrap(),
        "- [ ] Pay water 📅 2026-12-09 ^lib-abc12345\n"
    );

    write_note(
        &vault,
        "Tasks/Inbox.md",
        "- [x] Pay the water bill now ✅ 2026-12-02 ^lib-abc12345\n",
    );
    let after_edit = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: Some("Tasks/Inbox.md".into()),
            limit: None,
            offset: None,
        })
        .await
        .unwrap();
    let pay_again = after_edit
        .iter()
        .find(|task| task.id == "lib-abc12345")
        .unwrap();
    assert_eq!(pay_again.text, "Pay water");
    assert_eq!(pay_again.status, "open");
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        "- [x] Pay the water bill now ✅ 2026-12-02 ^lib-abc12345\n"
    );
}

/// The import drops the `#task` tag from the lines it imported. The rest of
/// the note stays, and a second import imports nothing.
#[tokio::test]
async fn import_drops_the_task_tag_from_the_task_lines_and_keeps_the_rest_of_the_note() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(
        &vault,
        "Tasks/Inbox.md",
        concat!(
            "# Inbox\n\n",
            "- [ ] Pay water 📅 2026-12-01 ^lib-abc12345 #task\n",
            "- [ ] Call dentist #task\n",
            "- [x] File taxes ✅ 2026-11-01 #task\n",
            "not a task #task\n",
        ),
    );

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 3);
    assert_eq!(first.skipped, 0);
    assert_eq!(first.updated, 0);
    assert_eq!(first.failed, 0);

    // The tag is gone from the task lines. The heading, the line that is not
    // a task, and the rest of every task line stay as they were.
    let after = concat!(
        "# Inbox\n\n",
        "- [ ] Pay water 📅 2026-12-01 ^lib-abc12345\n",
        "- [ ] Call dentist\n",
        "- [x] File taxes ✅ 2026-11-01\n",
        "not a task #task\n",
    );
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        after
    );

    // The `^lib-` id survives the tag, so the row and the note agree. The
    // line with no id gets one and keeps its old text key.
    let tasks = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: None,
            limit: Some(20),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(tasks.len(), 3);
    let pay = tasks.iter().find(|task| task.text == "Pay water").unwrap();
    assert_eq!(pay.id, "lib-abc12345");
    assert!(pay.has_stable_id);
    assert_eq!(pay.due_date.as_deref(), Some("2026-12-01"));
    let dentist = tasks
        .iter()
        .find(|task| task.text == "Call dentist")
        .unwrap();
    assert!(!dentist.has_stable_id);
    assert!(dentist.id.starts_with("line-"));
    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let stored = outbox.get_task(&dentist.id).unwrap().unwrap();
    assert_eq!(stored.legacy_text_key.as_deref(), Some("Call dentist"));

    // A second import imports nothing and leaves the note alone.
    let second = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 3);
    assert_eq!(second.updated, 0);
    assert_eq!(second.failed, 0);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        after
    );
    let rows = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: None,
            limit: Some(20),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
}

/// A line whose import failed keeps its `#task` tag and gains `#duplicate`.
/// The mark goes before the block id, so the id stays the last token and the
/// next run fails the same line again.
#[tokio::test]
async fn import_keeps_the_tag_on_a_failed_line_and_marks_it_duplicate() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(
        &vault,
        "Tasks/Inbox.md",
        "- [ ] Pay water ^lib-abc12345 #task\n",
    );
    write_note(
        &vault,
        "Tasks/Later.md",
        "- [ ] Pay water ^lib-abc12345 #task\n",
    );

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 1);
    assert_eq!(first.failed, 1);
    assert_eq!(first.skipped, 0);
    assert_eq!(first.updated, 0);

    // The imported line loses the tag.
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        "- [ ] Pay water ^lib-abc12345\n"
    );
    // The failed line keeps the tag and gains the mark before the block id.
    let later = "- [ ] Pay water #duplicate ^lib-abc12345 #task\n";
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Later.md")).unwrap(),
        later
    );

    // A second run imports nothing, fails the same line, and adds no second
    // mark. The id did not move, so the line still resolves to the same row.
    let second = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 1);
    assert_eq!(second.updated, 0);
    assert_eq!(second.failed, 1);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Later.md")).unwrap(),
        later
    );

    let rows = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: None,
            limit: Some(20),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "lib-abc12345");
    assert_eq!(rows[0].note_path, "Tasks/Inbox.md");
}

/// A nested task line keeps its indent and loses its tag. The cut lands on
/// the tag, not on the text before it.
#[tokio::test]
async fn import_keeps_a_nested_line_indented_and_drops_its_tag() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(
        &vault,
        "Tasks/Inbox.md",
        concat!(
            "- [ ] Plan trip #task\n",
            "  - [ ] Book flights #task 📅 2026-11-30\n",
            "    - [ ] Pick dates #task\n",
        ),
    );
    // The walk skips the archive, so a task line there keeps its tag.
    write_note(
        &vault,
        "Archive/Old.md",
        "- [ ] Hidden archive task #task\n",
    );

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 3);
    assert_eq!(first.skipped, 0);
    assert_eq!(first.updated, 0);
    assert_eq!(first.failed, 0);

    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        concat!(
            "- [ ] Plan trip\n",
            "  - [ ] Book flights 📅 2026-11-30\n",
            "    - [ ] Pick dates\n",
        )
    );
    assert_eq!(
        std::fs::read_to_string(vault.join("Archive/Old.md")).unwrap(),
        "- [ ] Hidden archive task #task\n"
    );

    // The rows carry the text of the line as it stands after the tag is gone.
    let tasks = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: None,
            limit: Some(20),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(tasks.len(), 3);
    let trip = tasks.iter().find(|task| task.text == "Plan trip").unwrap();
    assert_eq!(trip.due_date, None);
    let flights = tasks
        .iter()
        .find(|task| task.text == "Book flights")
        .unwrap();
    assert_eq!(flights.due_date.as_deref(), Some("2026-11-30"));

    // A second import imports nothing and leaves the note alone.
    let second = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 3);
    assert_eq!(second.failed, 0);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        concat!(
            "- [ ] Plan trip\n",
            "  - [ ] Book flights 📅 2026-11-30\n",
            "    - [ ] Pick dates\n",
        )
    );
}

/// Every tag on a line goes. One tag left behind would still be read as a
/// task by the digest.
#[tokio::test]
async fn import_drops_every_task_tag_on_a_line() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(&vault, "Tasks/Inbox.md", "- [ ] Pay water #task #task\n");

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 1);
    assert_eq!(first.failed, 0);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        "- [ ] Pay water\n"
    );

    let second = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 1);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        "- [ ] Pay water\n"
    );
}

/// A line that starts with two tags must not end the import. Both tags claim
/// the space between them, so the two cuts overlap.
#[tokio::test]
async fn import_survives_a_line_that_starts_with_two_task_tags() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(
        &vault,
        "Tasks/Inbox.md",
        "#task #task\n- [ ] Pay water #task\n",
    );

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 1);
    assert_eq!(first.failed, 0);
    // The line that is not a task keeps its tags. The task line loses its own.
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        "#task #task\n- [ ] Pay water\n"
    );
}

/// A line whose row holds older text keeps its tag. The import never changes
/// a stored row, so that row does not stand for the line the note holds now,
/// and a task is never hidden without a row that stands for it.
#[tokio::test]
async fn import_keeps_the_tag_on_a_line_whose_row_holds_older_text() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::agent("liberado-life", "task-import");
    let vault = dir.path().join("vault");
    write_note(
        &vault,
        "Tasks/Inbox.md",
        "- [ ] Pay water ^lib-abc12345 #task\n",
    );

    let first = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(first.imported, 1);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        "- [ ] Pay water ^lib-abc12345\n"
    );

    // Obsidian rewords the line and puts the tag back. The row still holds the
    // old text, so the line keeps its tag.
    let edited = "- [ ] Pay the water bill ^lib-abc12345 #task\n";
    write_note(&vault, "Tasks/Inbox.md", edited);

    let second = svc.import_tasks(&prov).await.unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 1);
    assert_eq!(second.failed, 0);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        edited
    );

    let rows = svc
        .list_tasks(&ListTasksQuery {
            status: Some("all".into()),
            note_path: None,
            limit: Some(20),
            offset: None,
        })
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "Pay water");
}

#[tokio::test]
async fn complete_noted_task_writes_the_row_and_an_event_and_leaves_the_note() {
    let (dir, svc) = setup().await;
    let prov = WriteProvenance::human();
    let created = svc
        .create_task(
            &CreateTaskRequest {
                text: "Call dentist".into(),
                due_date: None,
                scheduled_date: None,
                priority: None,
                note_path: Some("Tasks/Inbox.md".into()),
                idempotency_key: Some("dentist".into()),
            },
            &prov,
        )
        .await
        .unwrap();
    let vault = dir.path().join("vault");
    let original = "- [ ] Call dentist 📅 2026-12-06 #task ^lib-placeholder\n";
    write_note(&vault, "Tasks/Inbox.md", original);

    let missing = svc
        .complete_noted_task("Tasks/Inbox.md", "Other task", &prov)
        .await
        .unwrap();
    assert!(missing.is_none());

    let done = svc
        .complete_noted_task("Tasks/Inbox.md", "Call dentist", &prov)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.id, created.task.id);
    assert!(!done.already_completed);
    assert!(!done.recurring);
    assert_eq!(
        std::fs::read_to_string(vault.join("Tasks/Inbox.md")).unwrap(),
        original
    );

    let id = done.id.clone();
    drop(svc);
    let outbox = Outbox::open(&dir.path().join("liberado.db")).unwrap();
    let row = outbox.get_task(&id).unwrap().unwrap();
    assert_eq!(row.status, "done");
    assert_eq!(row.done_date.as_deref(), Some(done.done_date.as_str()));
    let kinds: Vec<_> = outbox
        .list_task_events(&id)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![EVENT_CREATE.to_string(), EVENT_COMPLETE.to_string()]
    );
}

#[tokio::test]
async fn complete_noted_task_prefers_the_open_row_and_refuses_two_open_rows() {
    let (_dir, svc) = setup().await;
    let prov = WriteProvenance::human();
    let make = |key: &str| CreateTaskRequest {
        text: "Call dentist".into(),
        due_date: None,
        scheduled_date: None,
        priority: None,
        note_path: Some("Tasks/Inbox.md".into()),
        idempotency_key: Some(key.into()),
    };
    let done_row = svc.create_task(&make("done"), &prov).await.unwrap();
    svc.complete_task(&done_row.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    let open_row = svc.create_task(&make("open"), &prov).await.unwrap();
    let done = svc
        .complete_noted_task("Tasks/Inbox.md", "Call dentist", &prov)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.id, open_row.task.id);
    assert!(!done.already_completed);

    let left = svc.create_task(&make("left"), &prov).await.unwrap();
    let right = svc.create_task(&make("right"), &prov).await.unwrap();
    let err = svc
        .complete_noted_task("Tasks/Inbox.md", "Call dentist", &prov)
        .await
        .unwrap_err();
    assert!(matches!(err, LifeError::Conflict(_)));
    let still_open = svc
        .list_tasks(&ListTasksQuery {
            status: Some("open".into()),
            note_path: Some("Tasks/Inbox.md".into()),
            limit: None,
            offset: None,
        })
        .await
        .unwrap();
    let ids: Vec<_> = still_open.iter().map(|task| task.id.as_str()).collect();
    assert!(ids.contains(&left.task.id.as_str()));
    assert!(ids.contains(&right.task.id.as_str()));
    assert!(!ids.contains(&open_row.task.id.as_str()));
}

fn write_note(vault: &std::path::Path, rel: &str, body: &str) {
    let path = vault.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, body).unwrap();
}
