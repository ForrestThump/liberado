//! Schedule fire cursor for mechanical reminder catch-up.

use liberado_common::UtcStamp;

/// Read and advance schedule cursors without pulling in the outbox crate.
pub trait ScheduleCursorStore: Send + Sync {
    /// On first sight, persist `now` and return it (no backfill window).
    fn ensure(&self, schedule: &str, now: UtcStamp) -> UtcStamp;

    /// Advance the persisted cursor after a firing is emitted. Default no-op for test doubles
    /// that only exercise `ensure`.
    fn record(&self, _schedule: &str, _fire: UtcStamp) {}
}
