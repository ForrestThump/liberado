//! Reminders domain backed directly by the durable SQLite outbox (`liberado.db`).

use jiff::Timestamp;
use liberado_common::UtcStamp;
use liberado_outbox::{
    DeliveryChannel, EnqueueOutcome, NewReminder, OutboxCounts, OwnerSnoozeResult, REMINDER,
    VisibleReminder,
};
use serde::{Deserialize, Serialize};

use crate::error::{LifeError, LifeResult};
use crate::store::LifeService;

const MAX_SNOOZE_MINUTES: i64 = 60 * 24 * 7;

#[derive(Debug, Default, Deserialize)]
pub struct ListRemindersQuery {
    /// `"pending"` (default) or `"all"`.
    pub status: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RemindersView {
    pub counts: OutboxCountsView,
    pub reminders: Vec<ReminderItem>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct OutboxCountsView {
    pub pending: u64,
    pub failed: u64,
    pub dead: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_pending_secs: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReminderItem {
    pub id: i64,
    pub channel: String,
    pub target_host: String,
    pub title: String,
    pub state: String,
    pub attempts: i64,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateReminderRequest {
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// RFC 3339 UTC timestamp (e.g. `2026-11-29T18:00:00Z`).
    pub due_at: String,
    /// Delivery channel: `webpush` (default), `telegram`, or `matrix`.
    pub channel: Option<String>,
    pub target: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CreateReminderResponse {
    pub created: bool,
    pub id: Option<i64>,
    pub channel: String,
    pub due_at: String,
}

#[derive(Debug, Deserialize)]
pub struct SnoozeReminderRequest {
    pub minutes: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SnoozeReminderResponse {
    pub id: i64,
    pub follow_up_id: i64,
    pub minutes: i64,
}

impl LifeService {
    pub fn list_reminders(&self, query: &ListRemindersQuery) -> LifeResult<RemindersView> {
        let outbox = self.require_outbox()?;
        let pending_only = match query.status.as_deref().map(str::trim) {
            None | Some("") | Some("pending") => true,
            Some("all") => false,
            Some(other) => {
                return Err(LifeError::BadRequest(format!(
                    "invalid reminders status '{other}' (expected pending or all)"
                )));
            }
        };
        let limit = query.limit.unwrap_or(50).clamp(1, 200);
        let counts: OutboxCounts = outbox.counts(UtcStamp::now())?;
        let visible = if pending_only {
            outbox.list_visible_open(limit)?
        } else {
            outbox.list_visible(limit)?
        };
        let reminders = visible
            .into_iter()
            .map(reminder_item_from_visible)
            .collect();
        Ok(RemindersView {
            counts: OutboxCountsView {
                pending: counts.pending,
                failed: counts.failed,
                dead: counts.dead,
                oldest_pending_secs: counts.oldest_pending_secs,
            },
            reminders,
        })
    }

    pub fn create_reminder(
        &self,
        req: &CreateReminderRequest,
    ) -> LifeResult<CreateReminderResponse> {
        let outbox = self.require_outbox()?;
        let title = req.title.trim();
        if title.is_empty() {
            return Err(LifeError::BadRequest(
                "reminder title must not be empty".into(),
            ));
        }
        let due_ts: Timestamp = req.due_at.trim().parse().map_err(|_| {
            LifeError::BadRequest(format!("invalid RFC 3339 due_at: '{}'", req.due_at))
        })?;
        let due_at = UtcStamp::from(due_ts);
        let channel_raw = req.channel.as_deref().unwrap_or("webpush").trim();
        let channel = DeliveryChannel::parse(channel_raw).ok_or_else(|| {
            LifeError::BadRequest(format!(
                "unknown reminder channel '{channel_raw}' (expected webpush, telegram, or matrix)"
            ))
        })?;
        let targets = resolve_targets(outbox, channel, req.target.as_deref())?;
        let base_key = req
            .idempotency_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(|k| format!("life/reminder/{k}"))
            .unwrap_or_else(|| format!("life/reminder/{}", ulid::Ulid::new()));

        let now = UtcStamp::now();
        let fanout = channel == DeliveryChannel::WebPush && req.target.is_none();
        let mut created = false;
        let mut first_id = None;
        for target in targets {
            let key = if fanout {
                format!("{base_key}/{target}")
            } else {
                base_key.clone()
            };
            let outcome = outbox.enqueue(
                &NewReminder {
                    idempotency_key: key,
                    channel: channel.as_str().to_string(),
                    target,
                    title: title.to_string(),
                    body: req.body.trim().to_string(),
                    due_at,
                    catch_up: true,
                    kind: Some(REMINDER.to_string()),
                    source: None,
                },
                now,
            )?;
            if let EnqueueOutcome::Inserted(id) = outcome {
                created = true;
                if first_id.is_none() {
                    first_id = Some(id);
                }
            }
        }
        Ok(CreateReminderResponse {
            created,
            id: first_id,
            channel: channel.as_str().to_string(),
            due_at: due_at.to_string(),
        })
    }

    pub fn snooze_reminder(
        &self,
        id: i64,
        req: &SnoozeReminderRequest,
    ) -> LifeResult<SnoozeReminderResponse> {
        if req.minutes <= 0 || req.minutes > MAX_SNOOZE_MINUTES {
            return Err(LifeError::BadRequest(format!(
                "minutes must be between 1 and {MAX_SNOOZE_MINUTES}"
            )));
        }
        let outbox = self.require_outbox()?;
        match outbox.owner_snooze(id, req.minutes, UtcStamp::now())? {
            OwnerSnoozeResult::Applied { follow_up_id } => Ok(SnoozeReminderResponse {
                id,
                follow_up_id,
                minutes: req.minutes,
            }),
            OwnerSnoozeResult::AlreadyResolved(existing) => Err(LifeError::Conflict(format!(
                "reminder {id} is already resolved as {existing}"
            ))),
            OwnerSnoozeResult::NotFound => {
                Err(LifeError::NotFound(format!("reminder {id} not found")))
            }
        }
    }
}

fn resolve_targets(
    outbox: &liberado_outbox::Outbox,
    channel: DeliveryChannel,
    override_target: Option<&str>,
) -> LifeResult<Vec<String>> {
    if let Some(t) = override_target.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(vec![t.to_string()]);
    }
    match channel {
        DeliveryChannel::WebPush => {
            let subs = outbox.subscription_ids()?;
            if subs.is_empty() {
                return Err(LifeError::Unavailable(
                    "no webpush subscription registered; subscribe a device or specify target"
                        .into(),
                ));
            }
            Ok(subs.into_iter().map(|id| format!("sub:{id}")).collect())
        }
        DeliveryChannel::Telegram => Ok(vec!["reminder".to_string()]),
        DeliveryChannel::Matrix => Ok(vec!["default".to_string()]),
    }
}

fn reminder_item_from_visible(row: VisibleReminder) -> ReminderItem {
    ReminderItem {
        id: row.id,
        channel: row.channel,
        target_host: row.target_host,
        title: row.title,
        state: row.state,
        attempts: row.attempts,
        created_at: row.created_at,
        last_error: row.last_error,
    }
}
