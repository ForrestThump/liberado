//! [`DeliverySink`] for the outbox worker.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use liberado_notify::TelegramNotifier;
use liberado_notify::web_push::{self, PushDelivery, REMINDER_TTL};
use liberado_outbox::{DeliveryBatch, DeliveryChannel, DeliveryOutcome, DeliverySink, Outbox};

const TELEGRAM_REMINDER_TIMEOUT: Duration = Duration::from_secs(15);

pub struct OutboxDelivery {
    outbox: Arc<Outbox>,
    vapid: Option<web_push::VapidKeys>,
    telegram: Option<Arc<TelegramReminderSender>>,
}

pub struct TelegramReminderSender {
    notifier: TelegramNotifier,
}

impl OutboxDelivery {
    pub fn new(
        outbox: Arc<Outbox>,
        vapid: Option<web_push::VapidKeys>,
        telegram: Option<Arc<TelegramReminderSender>>,
    ) -> Self {
        Self {
            outbox,
            vapid,
            telegram,
        }
    }

    pub fn vapid_public_key(&self) -> Option<String> {
        self.vapid
            .as_ref()
            .map(|keys| keys.public_key().to_string())
    }

    pub fn vapid_configured(&self) -> bool {
        self.vapid.is_some()
    }

    pub fn vapid_keys(&self) -> Option<web_push::VapidKeys> {
        self.vapid.clone()
    }
}

impl TelegramReminderSender {
    pub fn new(notifier: TelegramNotifier) -> Self {
        Self { notifier }
    }

    pub fn from_env() -> Option<Arc<Self>> {
        let token = std::env::var("LIBERADO_TELEGRAM_REMINDER_BOT_TOKEN").ok()?;
        let chat_id = std::env::var("LIBERADO_TELEGRAM_REMINDER_CHAT_ID").ok()?;
        if token.trim().is_empty() || chat_id.trim().is_empty() {
            return None;
        }
        let mut notifier = TelegramNotifier::new(token, chat_id);
        if let Ok(base) = std::env::var("LIBERADO_TELEGRAM_API_BASE") {
            let base = base.trim();
            if !base.is_empty() {
                notifier = notifier.with_api_base(base);
            }
        }
        Some(Arc::new(Self::new(notifier)))
    }

    async fn send(&self, text: &str) -> Result<(), String> {
        self.notifier
            .send_verified_text(text, TELEGRAM_REMINDER_TIMEOUT)
            .await
            .map_err(|err| err.to_string())
    }
}

#[async_trait]
impl DeliverySink for OutboxDelivery {
    fn readiness(&self, channel: &str, target: &str) -> std::result::Result<(), String> {
        let Some(channel) = DeliveryChannel::parse(channel) else {
            return Err(format!("unknown channel '{channel}'"));
        };
        self.channel_readiness(channel, target)
    }

    async fn deliver(&self, batch: &DeliveryBatch) -> DeliveryOutcome {
        let Some(channel) = batch.delivery_channel() else {
            return DeliveryOutcome::Unconfigured(format!(
                "channel '{}' is not wired",
                batch.channel
            ));
        };
        self.deliver_channel(channel, batch).await
    }
}

impl OutboxDelivery {
    pub fn channel_readiness(
        &self,
        channel: DeliveryChannel,
        target: &str,
    ) -> std::result::Result<(), String> {
        match channel {
            DeliveryChannel::WebPush => self.webpush_readiness(target),
            DeliveryChannel::Telegram => self.telegram_readiness(),
            DeliveryChannel::Matrix => Err("matrix reminders are disabled".into()),
        }
    }

    fn webpush_readiness(&self, target: &str) -> std::result::Result<(), String> {
        if self.vapid.is_none() {
            return Err(
                "set LIBERADO_VAPID_PUBLIC_KEY, LIBERADO_VAPID_PRIVATE_KEY, LIBERADO_VAPID_SUBJECT"
                    .into(),
            );
        }
        if target.is_empty() || target == "sub:" {
            return Err("no push subscriptions".into());
        }
        Ok(())
    }

    fn telegram_readiness(&self) -> std::result::Result<(), String> {
        if self.telegram.is_none() {
            return Err("reminder Telegram bot is not configured".into());
        }
        Ok(())
    }

    async fn deliver_channel(
        &self,
        channel: DeliveryChannel,
        batch: &DeliveryBatch,
    ) -> DeliveryOutcome {
        match channel {
            DeliveryChannel::WebPush => self.deliver_webpush(batch).await,
            DeliveryChannel::Telegram => self.deliver_telegram(batch).await,
            DeliveryChannel::Matrix => {
                DeliveryOutcome::Unconfigured("matrix reminders are disabled".into())
            }
        }
    }

    async fn deliver_webpush(&self, batch: &DeliveryBatch) -> DeliveryOutcome {
        let Some(keys) = self.vapid.as_ref() else {
            return DeliveryOutcome::Unconfigured(
                "set LIBERADO_VAPID_PUBLIC_KEY, LIBERADO_VAPID_PRIVATE_KEY, LIBERADO_VAPID_SUBJECT"
                    .into(),
            );
        };
        let Some(sub_id) = batch.target.strip_prefix("sub:") else {
            return DeliveryOutcome::Unconfigured("push target is missing".into());
        };
        let Ok(id) = sub_id.parse::<i64>() else {
            return DeliveryOutcome::Retryable("push target id".into());
        };
        let Ok(Some(sub)) = self.outbox.subscription_keys(id) else {
            return DeliveryOutcome::Gone;
        };
        let input = push_input_from_batch(batch);
        let payload = web_push::reminder_payload(&input);
        let row_ids = batch.ids();
        let delivery = web_push::post_push(
            keys,
            web_push::PushRequest {
                endpoint: &sub.endpoint,
                p256dh: &sub.p256dh,
                auth: &sub.auth,
                payload: payload.as_bytes(),
                ttl_secs: REMINDER_TTL,
                urgency: "high",
                topic: None,
            },
            web_push::PushAttemptIds {
                row_ids: &row_ids,
                subscription_id: id,
            },
        )
        .await;
        match delivery {
            PushDelivery::Accepted => DeliveryOutcome::Accepted,
            PushDelivery::Gone => DeliveryOutcome::Gone,
            PushDelivery::Failed => DeliveryOutcome::Retryable("web push rejected".into()),
        }
    }

    async fn deliver_telegram(&self, batch: &DeliveryBatch) -> DeliveryOutcome {
        let Some(sender) = self.telegram.as_ref() else {
            return DeliveryOutcome::Unconfigured("reminder Telegram bot is not configured".into());
        };
        let text = format!("{}\n{}", batch.title, batch.body);
        match sender.send(&text).await {
            Ok(()) => DeliveryOutcome::Accepted,
            Err(message) => DeliveryOutcome::Retryable(message),
        }
    }
}

pub fn push_input_from_batch(batch: &DeliveryBatch) -> web_push::ReminderPushInput {
    let source = batch
        .source
        .as_ref()
        .and_then(|value| serde_json::to_value(value).ok());
    web_push::ReminderPushInput {
        title: batch.title.clone(),
        body: batch.body.clone(),
        tag: batch.tag.clone(),
        rows: batch
            .rows
            .iter()
            .map(|row| (row.id, row.token.clone()))
            .collect(),
        kind: batch.kind.clone(),
        outbox_id: batch.outbox_id,
        due_at: batch.due_at,
        late: batch.late,
        source,
        items: batch
            .items
            .iter()
            .map(|item| (item.outbox_id, item.kind.clone(), item.title.clone()))
            .collect(),
    }
}
