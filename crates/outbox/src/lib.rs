//! Durable reminder outbox.
//!
//! The file is `<data_dir>/liberado.db`. A `schema_meta` row leaves room for a later
//! mailbox in the same file. Schema version 6 adds the task row and its event
//! history beside the outbox tables. Schema version 7 adds habit rows and
//! check-ins in that same file. A habit completion is one `habit_checkins` row.
//! Schema version 8 adds `habits.archived_at` and `habit_reminder_times`.
//! Schema version 9 adds `habit_recurrence` and `habit_recurrence_weekdays`.
//! A recurrence rule does not store a clock time. Due days are computed from
//! the rule and the earliest check-in. The
//! worker is the only sender. Claim, accept,
//! and fail are single transactions.

mod ack;
mod auth_store;
mod batch;
mod completion_diff;
mod completion_time;
mod completions;
pub mod copy;
mod cursor;
mod error;
mod habit_due;
mod habit_record;
mod habit_recurrence;
mod keys;
mod kind;
mod migrate;
mod pass;
mod plan;
mod resolution;
mod row_detail;
mod row_open;
mod rows;
mod source;
mod store;
mod subs;
mod task_line;
mod task_record;
mod time;

pub use ack::constant_time_eq;
pub use auth_store::{
    PasskeyCredential, PasskeyRow, SESSION_ABSOLUTE, SESSION_IDLE, SessionRecord, hash_session_id,
};
pub use batch::{DeliveryBatch, DeliveryChannel, DeliveryOutcome, DeliveryRow};
pub use completion_diff::{SnapshotChange, TaskCounts, diff_snapshot};
pub use completion_time::{
    CompletionTiming, DoneHint, PRECISION_DATE, PRECISION_TAP, PRECISION_TICK, SOURCE_LIBERADO,
    SOURCE_OBSIDIAN, completion_stamp, completion_timing, local_date_of, local_noon_utc,
};
pub use completions::{
    CompletionDraft, DONE_HINT_MINUTES, NewCompletion, NoteApply, TaskCompletion, VoidDraft,
    content_fingerprint, liberado_life_completion, liberado_tap_completion,
};
pub use copy::DigestItem;
pub use error::Error;
pub use habit_due::HabitDueRow;
pub use habit_record::{
    HabitCheckin, HabitCheckinOutcome, HabitCompletionRow, HabitHistoryRow, HabitRecord,
    HabitReminderSet, HabitReminderSlot,
};
pub use habit_recurrence::{
    HabitRecurrence, HabitRecurrenceSet, RecurrenceEnd, RecurrenceUnit, parse_habit_recurrence,
};
pub use keys::{content_id, fanout_key, key_hash_suffix, task_key};
pub use kind::{
    DIGEST, EVENT_LIST, EVENT_START, HABIT, JOB_ERROR, REMINDER, TASK_DUE, TASK_LIST, TEST,
};
pub use pass::{DeliverySink, PassLimits, PassReport, run_pass};
pub use plan::{
    FanoutInput, OpenRow, PlannedTarget, TelegramMode, coalesce, fallback_reason,
    in_catchup_window, plan_targets,
};
pub use resolution::{
    OwnerResolveResult, OwnerSnoozeResult, RES_COMPLETED, RES_DISMISSED, RES_SNOOZED,
};
pub use row_detail::OutboxRecord;
pub use rows::{EnqueueOutcome, NewReminder, OutboxCounts, VisibleReminder};
pub use source::OutboxSource;
pub use store::Outbox;
pub use subs::{NewSubscription, SubscriptionKeys, SubscriptionView, WeekTarget};
pub use task_line::{
    collapse_whitespace, line_is_recurring, strip_task_metadata, task_identity_key,
};
pub use task_record::{
    EVENT_ARCHIVE, EVENT_COMPLETE, EVENT_CREATE, EVENT_EDIT, EVENT_SNOOZE, EVENT_VOID,
    STATUS_ARCHIVED, STATUS_DONE, STATUS_OPEN, TaskComplete, TaskEvent, TaskImportOutcome,
    TaskListQuery, TaskRecord, TaskUpdate, TaskWrite,
};

#[cfg(test)]
mod fault_tests;

pub const DB_FILE: &str = "liberado.db";
