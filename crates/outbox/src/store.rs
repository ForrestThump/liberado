use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;

use crate::error::{Error, Result};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT OR IGNORE INTO schema_meta(key, value) VALUES ('version', '1');
CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY,
    idempotency_key TEXT NOT NULL UNIQUE,
    channel TEXT NOT NULL,
    target TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    lease_until TEXT,
    created_at TEXT NOT NULL,
    accepted_at TEXT,
    acked_at TEXT,
    finished_at TEXT,
    last_error TEXT,
    due_at TEXT NOT NULL,
    catch_up INTEGER NOT NULL DEFAULT 0,
    ack_token_hash BLOB NOT NULL,
    ack_token TEXT
);
CREATE TABLE IF NOT EXISTS push_subscriptions (
    id INTEGER PRIMARY KEY,
    endpoint TEXT NOT NULL UNIQUE,
    p256dh TEXT NOT NULL,
    auth TEXT NOT NULL,
    label TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS schedule_cursor (
    name TEXT PRIMARY KEY,
    last_fire_utc TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS outbox_due ON outbox(state, next_attempt_at);
";

pub struct Outbox {
    conn: Mutex<Connection>,
}

impl Outbox {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| Error::Invalid(err.to_string()))?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(SCHEMA)?;
        crate::migrate::migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Write an atomic, consistent standalone SQLite snapshot to `dest` via `VACUUM INTO`.
    ///
    /// Unlike copying `liberado.db` directly, `VACUUM INTO` works safely while WAL transactions
    /// are active and produces a self-contained database file requiring no `-wal`/`-shm` sidecars.
    pub fn backup_to(&self, dest: &Path) -> Result<()> {
        if let Some(parent) = dest.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| Error::Invalid(err.to_string()))?;
        }
        if dest.exists() {
            std::fs::remove_file(dest).map_err(|err| Error::Invalid(err.to_string()))?;
        }
        let target = dest
            .to_str()
            .ok_or_else(|| Error::Invalid("backup destination path is not valid UTF-8".into()))?;
        self.lock().execute("VACUUM INTO ?1", [target])?;
        Ok(())
    }
}

#[cfg(test)]
mod backup_tests {
    use super::*;
    use crate::{NewReminder, OutboxSource};
    use liberado_common::UtcStamp;

    #[test]
    fn backup_to_writes_consistent_snapshot_with_rows_and_cursors() {
        let src_dir = tempfile::tempdir().unwrap();
        let dst_dir = tempfile::tempdir().unwrap();
        let outbox = Outbox::open(&src_dir.path().join("liberado.db")).unwrap();
        let now = UtcStamp::now();
        let empty = outbox.counts(now).unwrap();
        assert_eq!(empty.pending, 0);
        assert_eq!(empty.oldest_pending_secs, None);
        outbox
            .enqueue(
                &NewReminder {
                    idempotency_key: "snap-key-1".into(),
                    channel: crate::DeliveryChannel::Telegram.as_str().into(),
                    target: "chat".into(),
                    title: "Pay electric".into(),
                    body: "Due today".into(),
                    due_at: now,
                    catch_up: false,
                    kind: Some(crate::REMINDER.into()),
                    source: Some(OutboxSource::Schedule {
                        name: "daily".into(),
                    }),
                },
                now,
            )
            .unwrap();
        outbox.record_cursor("daily", now).unwrap();

        let snap = dst_dir.path().join("snapshot.db");
        outbox.backup_to(&snap).unwrap();

        let restored = Outbox::open(&snap).unwrap();
        let counts = restored.counts(now).unwrap();
        assert_eq!(counts.pending, 1);
        assert!(restored.cursor("daily").unwrap().is_some());
    }
}
