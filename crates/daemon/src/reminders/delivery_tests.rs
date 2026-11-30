//! Unit tests for outbox delivery readiness and Telegram env wiring.

use std::sync::Arc;

use liberado_outbox::{DeliverySink, Outbox};

use liberado_outbox::{DeliveryBatch, DeliveryRow, TASK_DUE};

use super::{OutboxDelivery, TelegramReminderSender, push_input_from_batch};

const TEST_VAPID_PUBLIC: &str =
    "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8";
const TEST_VAPID_PRIVATE: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";

fn open_outbox() -> Arc<Outbox> {
    let path = tempfile::NamedTempFile::new()
        .unwrap()
        .into_temp_path()
        .keep()
        .unwrap();
    Arc::new(Outbox::open(&path).unwrap())
}

struct EnvRestore {
    token: Option<std::ffi::OsString>,
    chat: Option<std::ffi::OsString>,
    vapid_public: Option<std::ffi::OsString>,
    vapid_private: Option<std::ffi::OsString>,
    vapid_subject: Option<std::ffi::OsString>,
}

impl EnvRestore {
    fn snapshot() -> Self {
        Self {
            token: std::env::var_os("LIBERADO_TELEGRAM_REMINDER_BOT_TOKEN"),
            chat: std::env::var_os("LIBERADO_TELEGRAM_REMINDER_CHAT_ID"),
            vapid_public: std::env::var_os("LIBERADO_VAPID_PUBLIC_KEY"),
            vapid_private: std::env::var_os("LIBERADO_VAPID_PRIVATE_KEY"),
            vapid_subject: std::env::var_os("LIBERADO_VAPID_SUBJECT"),
        }
    }

    fn restore(self) {
        // SAFETY(test): tests in this module run serially via the lock below.
        unsafe {
            restore_var("LIBERADO_TELEGRAM_REMINDER_BOT_TOKEN", self.token);
            restore_var("LIBERADO_TELEGRAM_REMINDER_CHAT_ID", self.chat);
            restore_var("LIBERADO_VAPID_PUBLIC_KEY", self.vapid_public);
            restore_var("LIBERADO_VAPID_PRIVATE_KEY", self.vapid_private);
            restore_var("LIBERADO_VAPID_SUBJECT", self.vapid_subject);
        }
    }
}

unsafe fn restore_var(key: &str, value: Option<std::ffi::OsString>) {
    unsafe {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn with_test_env<F: FnOnce()>(telegram: Option<(&str, &str)>, vapid: bool, f: F) {
    let _g = ENV_LOCK.lock().unwrap();
    let saved = EnvRestore::snapshot();
    // SAFETY(test): hold ENV_LOCK for the whole test closure.
    unsafe {
        std::env::remove_var("LIBERADO_TELEGRAM_REMINDER_BOT_TOKEN");
        std::env::remove_var("LIBERADO_TELEGRAM_REMINDER_CHAT_ID");
        std::env::remove_var("LIBERADO_VAPID_PUBLIC_KEY");
        std::env::remove_var("LIBERADO_VAPID_PRIVATE_KEY");
        std::env::remove_var("LIBERADO_VAPID_SUBJECT");
        if let Some((token, chat)) = telegram {
            std::env::set_var("LIBERADO_TELEGRAM_REMINDER_BOT_TOKEN", token);
            std::env::set_var("LIBERADO_TELEGRAM_REMINDER_CHAT_ID", chat);
        }
        if vapid {
            std::env::set_var("LIBERADO_VAPID_PUBLIC_KEY", TEST_VAPID_PUBLIC);
            std::env::set_var("LIBERADO_VAPID_PRIVATE_KEY", TEST_VAPID_PRIVATE);
            std::env::set_var("LIBERADO_VAPID_SUBJECT", "mailto:push-test@example.com");
        }
    }
    f();
    saved.restore();
}

#[test]
fn readiness_reports_webpush_gaps() {
    with_test_env(None, false, || {
        let delivery = OutboxDelivery::new(open_outbox(), None, None);
        let sink: &dyn DeliverySink = &delivery;
        assert!(sink.readiness("webpush", "sub:1").is_err());
    });
    with_test_env(None, true, || {
        let keys = liberado_notify::web_push::load_vapid()
            .expect("load")
            .expect("keys");
        let delivery = OutboxDelivery::new(open_outbox(), Some(keys), None);
        let sink: &dyn DeliverySink = &delivery;
        assert_eq!(
            sink.readiness("webpush", "").unwrap_err(),
            "no push subscriptions"
        );
        assert!(sink.readiness("webpush", "sub:9").is_ok());
    });
}

#[test]
fn readiness_covers_telegram_matrix_and_unknown() {
    with_test_env(Some(("test-bot-token", "999")), false, || {
        let telegram = TelegramReminderSender::from_env().expect("telegram");
        let delivery = OutboxDelivery::new(open_outbox(), None, Some(telegram));
        let sink: &dyn DeliverySink = &delivery;
        assert!(sink.readiness("telegram", "reminder").is_ok());
    });
    with_test_env(None, false, || {
        let delivery = OutboxDelivery::new(open_outbox(), None, None);
        let sink: &dyn DeliverySink = &delivery;
        assert_eq!(
            sink.readiness("telegram", "reminder").unwrap_err(),
            "reminder Telegram bot is not configured"
        );
        assert_eq!(
            sink.readiness("matrix", "!room:example").unwrap_err(),
            "matrix reminders are disabled"
        );
        assert!(sink.readiness("sms", "x").unwrap_err().contains("unknown"));
    });
}

#[test]
fn from_env_requires_both_non_empty_vars() {
    with_test_env(Some(("", "1")), false, || {
        assert!(TelegramReminderSender::from_env().is_none());
    });
    with_test_env(Some(("token", "  ")), false, || {
        assert!(TelegramReminderSender::from_env().is_none());
    });
    with_test_env(Some(("token", "42")), false, || {
        assert!(TelegramReminderSender::from_env().is_some());
    });
    with_test_env(None, false, || {
        assert!(TelegramReminderSender::from_env().is_none());
    });
}

#[tokio::test]
async fn reminder_telegram_from_env_honors_api_base_override() {
    use liberado_outbox::{DeliveryOutcome, DeliverySink};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/botbase-tok/sendMessage"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "ok": true, "result": { "message_id": 1 } })),
        )
        .expect(1)
        .mount(&mock)
        .await;

    let sender = {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = EnvRestore::snapshot();
        let saved_base = std::env::var_os("LIBERADO_TELEGRAM_API_BASE");
        // SAFETY(test): serialized by ENV_LOCK.
        unsafe {
            std::env::set_var("LIBERADO_TELEGRAM_REMINDER_BOT_TOKEN", "base-tok");
            std::env::set_var("LIBERADO_TELEGRAM_REMINDER_CHAT_ID", "777");
            std::env::set_var("LIBERADO_TELEGRAM_API_BASE", format!("{}/bot", mock.uri()));
        }
        let s = TelegramReminderSender::from_env().expect("sender configured");
        // SAFETY(test): serialized by ENV_LOCK.
        unsafe {
            restore_var("LIBERADO_TELEGRAM_API_BASE", saved_base);
        }
        saved.restore();
        s
    };

    let delivery = OutboxDelivery::new(open_outbox(), None, Some(sender));
    let sink: &dyn DeliverySink = &delivery;
    assert_eq!(
        sink.deliver(&sample_telegram_batch()).await,
        DeliveryOutcome::Accepted
    );
    mock.verify().await;
}

#[test]
fn web_push_payload_carries_outbox_id_and_kind() {
    let batch = DeliveryBatch {
        channel: "webpush".into(),
        target: "sub:1".into(),
        title: "Due now: Call dentist".into(),
        body: "Task due 2:00 PM · Tasks/Inbox.md".into(),
        tag: "row-42".into(),
        rows: vec![DeliveryRow {
            id: 42,
            token: "tok".into(),
        }],
        kind: TASK_DUE.into(),
        outbox_id: Some(42),
        due_at: None,
        late: false,
        source: None,
        items: Vec::new(),
    };
    let json = liberado_notify::web_push::reminder_payload(&push_input_from_batch(&batch));
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["kind"], TASK_DUE);
    assert_eq!(value["outbox_id"], 42);
    assert_eq!(value["url"], "/notifications/42");
}

fn sample_telegram_batch() -> DeliveryBatch {
    DeliveryBatch {
        channel: "telegram".into(),
        target: "reminder".into(),
        title: "Due now: Call dentist".into(),
        body: "Task due 2:00 PM".into(),
        tag: "row-42".into(),
        rows: vec![DeliveryRow {
            id: 42,
            token: "tok".into(),
        }],
        kind: TASK_DUE.into(),
        outbox_id: Some(42),
        due_at: None,
        late: false,
        source: None,
        items: Vec::new(),
    }
}

#[tokio::test]
async fn deliver_telegram_uses_shared_notify_transport_and_checks_ok_flag() {
    use liberado_notify::TelegramNotifier;
    use liberado_outbox::DeliveryOutcome;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/botremtok/sendMessage"))
        .and(body_json(serde_json::json!({
            "chat_id": "99",
            "text": "Due now: Call dentist\nTask due 2:00 PM",
        })))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": true, "result": {"message_id": 7}})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let sender = Arc::new(TelegramReminderSender::new(
        TelegramNotifier::new("remtok", "99").with_api_base(format!("{}/bot", server.uri())),
    ));
    let delivery = OutboxDelivery::new(open_outbox(), None, Some(sender));
    assert_eq!(
        delivery.deliver(&sample_telegram_batch()).await,
        DeliveryOutcome::Accepted
    );
    server.verify().await;
}

#[tokio::test]
async fn deliver_telegram_retries_on_ok_false_and_redacts_token_on_transport_error() {
    use liberado_notify::TelegramNotifier;
    use liberado_outbox::DeliveryOutcome;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/botremtok/sendMessage"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"ok": false, "description": "blocked"})),
        )
        .expect(1)
        .mount(&server)
        .await;

    let sender = Arc::new(TelegramReminderSender::new(
        TelegramNotifier::new("remtok", "99").with_api_base(format!("{}/bot", server.uri())),
    ));
    let delivery = OutboxDelivery::new(open_outbox(), None, Some(sender));
    assert_eq!(
        delivery.deliver(&sample_telegram_batch()).await,
        DeliveryOutcome::Retryable("telegram 200".into())
    );
    server.verify().await;

    let secret = "123456789:AAHdqTcvCH1vGWJxfSeofSAs0K5PALDsaw";
    let broken = Arc::new(TelegramReminderSender::new(
        TelegramNotifier::new(secret, "99").with_api_base("http://127.0.0.1:1/bot"),
    ));
    let broken_delivery = OutboxDelivery::new(open_outbox(), None, Some(broken));
    match broken_delivery.deliver(&sample_telegram_batch()).await {
        DeliveryOutcome::Retryable(msg) => {
            assert!(!msg.contains(secret), "leaked token: {msg}");
            assert!(!msg.contains("123456789:"), "leaked token prefix: {msg}");
        }
        other => panic!("expected Retryable, got {other:?}"),
    }
}

#[tokio::test]
async fn deliver_dispatches_typed_channels_and_rejects_unwired_names() {
    use liberado_outbox::{DeliveryChannel, DeliveryOutcome};

    let delivery = OutboxDelivery::new(open_outbox(), None, None);
    assert_eq!(
        delivery.channel_readiness(DeliveryChannel::Matrix, "!room:example"),
        Err("matrix reminders are disabled".into())
    );
    assert_eq!(
        delivery.channel_readiness(DeliveryChannel::Telegram, "reminder"),
        Err("reminder Telegram bot is not configured".into())
    );

    let mut matrix_batch = sample_telegram_batch();
    matrix_batch.channel = DeliveryChannel::Matrix.as_str().into();
    assert_eq!(
        delivery.deliver(&matrix_batch).await,
        DeliveryOutcome::Unconfigured("matrix reminders are disabled".into())
    );

    let mut sms_batch = sample_telegram_batch();
    sms_batch.channel = "sms".into();
    assert_eq!(
        delivery.deliver(&sms_batch).await,
        DeliveryOutcome::Unconfigured("channel 'sms' is not wired".into())
    );

    assert_eq!(
        delivery.deliver(&sample_telegram_batch()).await,
        DeliveryOutcome::Unconfigured("reminder Telegram bot is not configured".into())
    );

    let mut webpush_batch = sample_telegram_batch();
    webpush_batch.channel = DeliveryChannel::WebPush.as_str().into();
    assert!(matches!(
        delivery.deliver(&webpush_batch).await,
        DeliveryOutcome::Unconfigured(msg) if msg.contains("LIBERADO_VAPID_PUBLIC_KEY")
    ));
}
