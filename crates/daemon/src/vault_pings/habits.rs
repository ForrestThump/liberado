//! Habit reminder rows for the same minute tick that sends task reminders.
//!
//! Times are local `HH:MM` on the habit row. The tick hands each due row to the
//! outbox path tasks already use. An empty time list sends nothing.

use jiff::civil::{DateTime, Time};
use jiff::tz::TimeZone;
use liberado_common::UtcStamp;
use liberado_outbox::{HABIT, HabitReminderSlot, Outbox, OutboxSource, copy};

use super::local_time;
use super::tick::DueReminderRow;

pub(crate) fn due_habit_reminders(
    outbox: &Outbox,
    now: DateTime,
    zone_name: &str,
) -> Result<Vec<DueReminderRow>, liberado_outbox::Error> {
    let slots = outbox.list_habit_reminder_slots()?;
    Ok(rows_for_slots(&slots, now, zone_name))
}

fn rows_for_slots(
    slots: &[HabitReminderSlot],
    now: DateTime,
    zone_name: &str,
) -> Vec<DueReminderRow> {
    let zone = local_time::parse_zone(zone_name);
    slots
        .iter()
        .filter_map(|slot| due_row(slot, now, &zone))
        .collect()
}

fn due_row(slot: &HabitReminderSlot, now: DateTime, zone: &TimeZone) -> Option<DueReminderRow> {
    let time = clock(slot)?;
    if !local_time::same_local_minute(zone, now.date(), time, now) {
        return None;
    }
    let local = DateTime::from_parts(now.date(), time);
    let due_at = local_time::resolve_local(zone, local)?;
    Some(reminder_row(slot, now, due_at, zone))
}

fn clock(slot: &HabitReminderSlot) -> Option<Time> {
    let (hour, minute) = slot.local_time.split_once(':')?;
    Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
}

fn reminder_row(
    slot: &HabitReminderSlot,
    now: DateTime,
    due_at: UtcStamp,
    zone: &TimeZone,
) -> DueReminderRow {
    let clock = copy::format_time_12h(zone.clone(), due_at);
    DueReminderRow {
        idempotency_key: format!(
            "remind/habit/{}/{}/{}",
            slot.name_key,
            now.date(),
            slot.local_time
        ),
        title: copy::habit_reminder_title(&slot.name),
        body: copy::habit_reminder_body(&clock),
        due_at,
        kind: HABIT.to_string(),
        source: OutboxSource::Habit {
            name: slot.name.clone(),
        },
    }
}
