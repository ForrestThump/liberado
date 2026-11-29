use crate::copy::DigestItem;
use crate::source::OutboxSource;
use liberado_common::UtcStamp;

/// Typed reminder delivery channel stored in the outbox `channel` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeliveryChannel {
    WebPush,
    Telegram,
    Matrix,
}

impl DeliveryChannel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WebPush => "webpush",
            Self::Telegram => "telegram",
            Self::Matrix => "matrix",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "webpush" => Some(Self::WebPush),
            "telegram" => Some(Self::Telegram),
            "matrix" => Some(Self::Matrix),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct DeliveryRow {
    pub id: i64,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryBatch {
    pub channel: String,
    pub target: String,
    pub title: String,
    pub body: String,
    pub tag: String,
    pub rows: Vec<DeliveryRow>,
    pub kind: String,
    pub outbox_id: Option<i64>,
    pub due_at: Option<UtcStamp>,
    pub late: bool,
    pub source: Option<OutboxSource>,
    pub items: Vec<DigestItem>,
}

impl DeliveryBatch {
    pub fn ids(&self) -> Vec<i64> {
        self.rows.iter().map(|row| row.id).collect()
    }

    pub fn delivery_channel(&self) -> Option<DeliveryChannel> {
        DeliveryChannel::parse(&self.channel)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Accepted,
    Gone,
    Retryable(String),
    Unconfigured(String),
}

#[cfg(test)]
mod tests {
    use super::DeliveryChannel;

    #[test]
    fn delivery_channel_round_trips_known_names_and_rejects_unknown() {
        for channel in [
            DeliveryChannel::WebPush,
            DeliveryChannel::Telegram,
            DeliveryChannel::Matrix,
        ] {
            assert_eq!(DeliveryChannel::parse(channel.as_str()), Some(channel));
        }
        assert_eq!(DeliveryChannel::parse("sms"), None);
        assert_eq!(DeliveryChannel::parse(""), None);
    }
}
