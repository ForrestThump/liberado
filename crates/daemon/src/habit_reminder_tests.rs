//! A due habit reminder joins the same outbox rows the web notifications page reads.

use std::sync::Arc;

use jiff::civil::DateTime;
use liberado_common::UtcStamp;
use liberado_config::RemindersConfig;
use liberado_outbox::{HABIT, Outbox};

use super::{JobEffect, merge_habit_reminders};
use crate::reminders::{OutboxDelivery, enqueue_mechanical};
use crate::vault_pings::due_habit_reminders;

fn at() -> UtcStamp {
    UtcStamp::from_civil_utc(2026, 12, 9, 7, 0, 0).unwrap()
}

fn local(hour: i8, minute: i8) -> DateTime {
    DateTime::new(2026, 12, 9, hour, minute, 0, 0).unwrap()
}

#[test]
fn a_due_habit_reminder_is_handed_to_the_web_outbox() {
    let path = tempfile::NamedTempFile::new()
        .unwrap()
        .into_temp_path()
        .keep()
        .unwrap();
    let outbox = Arc::new(Outbox::open(&path).unwrap());
    outbox
        .check_in_habit("Sample", "2026-12-09", None, at(), "test")
        .unwrap();
    outbox
        .set_habit_reminders("Sample", &["07:00".into()], at())
        .unwrap();

    let early = due_habit_reminders(&outbox, local(8, 0), "UTC").unwrap();
    assert!(early.is_empty());
    assert!(matches!(
        merge_habit_reminders(JobEffect::Quiet, early),
        JobEffect::Quiet
    ));

    let due = due_habit_reminders(&outbox, local(7, 0), "UTC").unwrap();
    let JobEffect::RemindRows(items) = merge_habit_reminders(JobEffect::Quiet, due) else {
        panic!("due habit reminder must join the reminder rows");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, HABIT);

    let delivery = OutboxDelivery::new(Arc::clone(&outbox), None, None);
    let mut config = RemindersConfig::default();
    config.channels.telegram.mode = "off".into();
    enqueue_mechanical(&outbox, &config, &delivery, false, &items, at()).unwrap();

    let visible = outbox.list_visible(10).unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].channel, "webpush");
    let record = outbox.fetch_record(visible[0].id).unwrap().unwrap();
    assert_eq!(record.channel, "webpush");
    assert_eq!(record.kind, HABIT);

    outbox.archive_habit("Sample", at()).unwrap();
    let hidden = due_habit_reminders(&outbox, local(7, 0), "UTC").unwrap();
    assert!(hidden.is_empty());
}
