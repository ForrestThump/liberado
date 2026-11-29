//! End-to-end domain, idempotency, persistence, and concurrency/TOCTOU tests for `liberado-life`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberado_common::WriteProvenance;
use liberado_config_loader::LifeConfig;
use liberado_life::{
    AppendDailyNoteRequest, CheckinHabitRequest, CompleteTaskRequest, CreateEventRequest,
    CreateReminderRequest, CreateTaskRequest, LifeError, LifeService, ListEventsQuery,
    ListRemindersQuery, ListTasksQuery, SnoozeReminderRequest, SnoozeTaskRequest, dispatch_tool,
    store::CasDecision, tool_schemas,
};
use liberado_outbox::Outbox;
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

    // Simulate Obsidian inserting unrelated lines above the task.
    let inbox = dir.path().join("vault/Tasks/Inbox.md");
    let raw = std::fs::read_to_string(&inbox).unwrap();
    std::fs::write(&inbox, format!("# Header\n\nInserted note\n\n{raw}")).unwrap();

    // Snooze still locates the exact line via ^lib- ID.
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
    let after_snooze = std::fs::read_to_string(&inbox).unwrap();
    assert!(after_snooze.contains("📅 2026-12-05"));
    assert!(after_snooze.contains(&format!("^{}", created.task.id)));

    // Complete checks off the task and stamps ✅ YYYY-MM-DD before ^lib-.
    let done = svc
        .complete_task(&created.task.id, &CompleteTaskRequest::default(), &prov)
        .await
        .unwrap();
    assert!(!done.already_completed);
    let after_done = std::fs::read_to_string(&inbox).unwrap();
    assert!(after_done.contains("- [x] Pay water bill"));
    assert!(after_done.contains(&format!("✅ {} ^{}", done.done_date, created.task.id)));

    // Completing again is idempotent.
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
        })
        .await
        .unwrap();
    assert!(open.is_empty());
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
    let (_dir, svc) = setup().await;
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
    assert_eq!(list[0].current_streak, 3);
    assert_eq!(list[0].longest_streak, 3);
    assert!(list[0].checked_in_today);
    assert_eq!(list[0].total_checkins, 4);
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

    // Fire 12 concurrent task creations into the SAME Tasks/Inbox.md file.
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
        })
        .await
        .unwrap();
    assert_eq!(tasks.len(), 12, "all 12 parallel creates must survive");

    // Simulate an external Obsidian edit landing AFTER read and BEFORE CAS write on attempt 1.
    let inbox_fs = dir.path().join("vault/Tasks/Inbox.md");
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
async fn mcp_dispatch_exposes_all_13_tools_and_executes_round_trip() {
    let (_dir, svc) = setup().await;
    assert_eq!(tool_schemas().len(), 13);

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
