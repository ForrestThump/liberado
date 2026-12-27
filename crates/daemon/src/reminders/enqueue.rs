//! Enqueue mechanical reminders and run the outbox worker loop.

use liberado_common::UtcStamp;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use liberado_config::RemindersConfig;
use liberado_outbox::{
    EnqueueOutcome, FanoutInput, NewReminder, Outbox, PassLimits, TelegramMode, fanout_key,
    key_hash_suffix, plan_targets, run_pass,
};
use tracing::info;

use super::delivery::OutboxDelivery;

#[derive(Debug, Clone, PartialEq)]
pub struct MechanicalReminder {
    pub idempotency_key: String,
    pub title: String,
    pub body: String,
    pub due_at: UtcStamp,
    pub catch_up: bool,
    pub kind: String,
    pub source: Option<liberado_outbox::OutboxSource>,
}

pub fn enqueue_mechanical(
    outbox: &Outbox,
    config: &RemindersConfig,
    delivery: &OutboxDelivery,
    telegram_ready: bool,
    items: &[MechanicalReminder],
    now: UtcStamp,
) -> Result<(), String> {
    let vapid_ok = delivery.vapid_configured();
    let sub_ids = outbox.subscription_ids().map_err(|err| err.to_string())?;
    let mode = telegram_mode(&config.channels.telegram.mode);
    let (targets, fallback) = plan_targets(FanoutInput {
        mode,
        vapid_ok,
        subscription_ids: &sub_ids,
        telegram_ready,
    });
    if let Some(reason) = fallback {
        log_fallback_once(reason);
    }
    for item in items {
        for target in &targets {
            let key = fanout_key(&item.idempotency_key, target.channel, &target.target);
            let row = NewReminder {
                idempotency_key: key,
                channel: target.channel.into(),
                target: target.target.clone(),
                title: item.title.clone(),
                body: item.body.clone(),
                due_at: item.due_at,
                catch_up: item.catch_up,
                kind: Some(item.kind.clone()),
                source: item.source.clone(),
            };
            let outcome = outbox.enqueue(&row, now).map_err(|err| err.to_string())?;
            log_reminder_enqueue(&row, outcome);
        }
    }
    Ok(())
}

/// Ids, kind, due time, and a key hash. The key, path, title, and body stay out.
pub(crate) fn log_reminder_enqueue(row: &NewReminder, outcome: EnqueueOutcome) {
    let kind = row.kind.as_deref().unwrap_or("");
    let due_at = row
        .due_at
        .to_rfc3339_opts(liberado_common::Rfc3339Seconds::Secs, true);
    let key_hash = key_hash_suffix(&row.idempotency_key);
    let subscription_id = subscription_id(&row.target);
    match outcome {
        EnqueueOutcome::Inserted(row_id) => {
            log_inserted(row_id, kind, &due_at, &key_hash, subscription_id);
        }
        EnqueueOutcome::Duplicate => {
            log_duplicate(kind, &due_at, &key_hash, subscription_id);
        }
    }
}

fn log_inserted(
    row_id: i64,
    kind: &str,
    due_at: &str,
    key_hash: &str,
    subscription_id: Option<i64>,
) {
    match subscription_id {
        Some(subscription_id) => info!(
            row_id,
            kind, subscription_id, due_at, key_hash, "reminder_enqueued"
        ),
        None => info!(row_id, kind, due_at, key_hash, "reminder_enqueued"),
    }
}

fn log_duplicate(kind: &str, due_at: &str, key_hash: &str, subscription_id: Option<i64>) {
    match subscription_id {
        Some(subscription_id) => info!(
            reason = "duplicate",
            key_hash, kind, due_at, subscription_id, "reminder_enqueue_skipped"
        ),
        None => info!(
            reason = "duplicate",
            key_hash, kind, due_at, "reminder_enqueue_skipped"
        ),
    }
}

fn subscription_id(target: &str) -> Option<i64> {
    let rest = target.strip_prefix("sub:")?;
    if rest.is_empty() || !rest.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

pub fn should_run_delivery_pass(
    config: &RemindersConfig,
    now: UtcStamp,
    display_zone: &str,
) -> bool {
    !config.in_quiet_hours(now, display_zone)
}

pub fn spawn_worker(
    outbox: Arc<Outbox>,
    delivery: Arc<OutboxDelivery>,
    config: RemindersConfig,
    display_zone: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let limits = PassLimits {
            max_catchup: config.max_catchup_per_boot,
            max_attempts: i64::from(config.max_attempts),
            display_zone: &display_zone,
        };
        let sink: &dyn liberado_outbox::DeliverySink = delivery.as_ref();
        loop {
            let now = UtcStamp::now();
            if should_run_delivery_pass(&config, now, &display_zone)
                && let Err(err) = run_pass(&outbox, sink, now, limits).await
            {
                tracing::warn!(error = %err, "outbox pass failed");
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    })
}

fn telegram_mode(text: &str) -> TelegramMode {
    TelegramMode::parse(text).unwrap_or(TelegramMode::Fallback)
}

static FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);

fn log_fallback_once(reason: &str) {
    if FALLBACK_LOGGED.swap(true, Ordering::Relaxed) {
        return;
    }
    info!(reason, "Telegram carries reminders because Web Push cannot");
}

/// Record the schedule cursor after a mechanical enqueue commits.
pub fn record_schedule_fire(outbox: &Outbox, schedule: &str, fire: UtcStamp) -> Result<(), String> {
    outbox
        .record_cursor(schedule, fire)
        .map_err(|err| err.to_string())
}

/// First boot: anchor the cursor at `now` without replay.
pub fn ensure_schedule_cursor(
    outbox: &Outbox,
    schedule: &str,
    now: UtcStamp,
) -> Result<UtcStamp, String> {
    outbox
        .ensure_cursor(schedule, now)
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_hours_pauses_delivery_pass_only_inside_window() {
        let cfg = RemindersConfig {
            quiet_start: Some("22:00".into()),
            quiet_end: Some("07:00".into()),
            ..RemindersConfig::default()
        };
        let night = UtcStamp::from_civil_utc(2026, 6, 1, 23, 30, 0).expect("valid");
        let morning = UtcStamp::from_civil_utc(2026, 6, 2, 7, 30, 0).expect("valid");
        assert!(!should_run_delivery_pass(&cfg, night, "UTC"));
        assert!(should_run_delivery_pass(&cfg, morning, "UTC"));
    }
}
