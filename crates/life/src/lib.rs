//! # liberado-life
//!
//! Life domain service shared by `/api/life/*`, the Streamable HTTP `/mcp/life`
//! endpoint, and the `liberado-life-mcp` stdio bridge.
//!
//! Tasks and habits are rows in `liberado.db`. Task list, create, complete,
//! reopen, snooze, and archive write that file and do not rewrite a note. The
//! one-time task import removes a `#task` token from each stored line and leaves
//! the rest of the note. Habit
//! list, check-in, streak, history, archive, reminder times, recurrence, and due
//! days read and write that same file. A habit completion is its own row. The habits note is left
//! in place and is not the record. Events and daily notes stay in the vault.
//! Those note writes go through [`LifeService::update_note_cas`]:
//! 1. Per-note in-process async mutex prevents local write contention while letting distinct notes
//!    run in parallel.
//! 2. Optimistic compare-and-swap (`Precondition::ExpectBlob` / `Precondition::ExpectAbsent`)
//!    detects concurrent external edits from Obsidian or Syncthing.
//! 3. Bounded semantic retry re-reads and re-applies the mutation by stable ID rather than fragile
//!    line numbers, returning [`LifeError::Conflict`] if the file stays contested or the target
//!    was removed.

pub mod daily;
pub mod error;
pub mod events;
pub mod habits;
pub mod mcp_dispatch;
pub mod reminders;
pub mod store;
mod task_import;
pub mod tasks;

pub use daily::{AppendDailyNoteRequest, AppendDailyNoteResponse, DailyNoteView};
pub use error::{LifeError, LifeResult};
pub use events::{CreateEventRequest, CreateEventResponse, LifeEvent, ListEventsQuery};
pub use habits::{
    ArchiveHabitRequest, ArchiveHabitResponse, CheckinHabitRequest, CheckinHabitResponse,
    HabitCompletion, HabitDueDays, HabitDueQuery, HabitHistory, HabitHistoryQuery,
    HabitRecurrenceResponse, HabitStatus, SetHabitRemindersRequest, SetHabitRemindersResponse,
};
pub use mcp_dispatch::{
    LIFE_MCP_SERVER_NAME, LIFE_MCP_SERVER_VERSION, dispatch_tool, tool_schemas,
};
pub use reminders::{
    CreateReminderRequest, CreateReminderResponse, ListRemindersQuery, RemindersView,
    SnoozeReminderRequest, SnoozeReminderResponse,
};
pub use store::LifeService;
pub use task_import::TaskImportReport;
pub use tasks::{
    ArchiveTaskRequest, ArchiveTaskResponse, CompleteTaskRequest, CompleteTaskResponse,
    CreateTaskRequest, CreateTaskResponse, LifeTask, ListTasksQuery, ReopenTaskRequest,
    ReopenTaskResponse, SnoozeTaskRequest, SnoozeTaskResponse,
};
