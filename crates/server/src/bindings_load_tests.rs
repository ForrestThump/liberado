//! Load-time handling of stored channel bindings.

use std::path::{Path, PathBuf};

use liberado_conversation_store::Ulid;

use super::{BindingKey, BindingLoad, ChannelBindings};

fn temp_dir(tag: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("liberado-bindings-{tag}-{}", Ulid::new()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn load_in(dir: &Path, adopt: Option<BindingKey>) -> BindingLoad {
    BindingLoad {
        path: dir.join("channel-bindings.json"),
        legacy_path: dir.join("telegram-sticky-session"),
        adopt_key: adopt,
    }
}

async fn always_valid(_id: Ulid) -> bool {
    true
}

#[tokio::test]
async fn unsupported_channel_rows_are_skipped_on_load() {
    let dir = temp_dir("unsupported-channel");
    let key = BindingKey::telegram("chat-1", "bot-9");
    let id = Ulid::new();
    let file = serde_json::json!({
        "version": 1,
        "bindings": [
            {
                "channel": "unknown",
                "peer": "peer-1",
                "bot": "bot-1",
                "session_id": Ulid::new().to_string()
            },
            {
                "channel": "telegram",
                "peer": "chat-1",
                "bot": "bot-9",
                "session_id": id.to_string(),
                "active": true
            }
        ]
    });
    std::fs::write(dir.join("channel-bindings.json"), file.to_string()).unwrap();
    let loaded = ChannelBindings::load(load_in(&dir, Some(key.clone())), always_valid).await;
    assert_eq!(loaded.get(&key).await, Some(id));
    let saved = std::fs::read_to_string(dir.join("channel-bindings.json")).unwrap();
    assert!(
        !saved.contains("unknown"),
        "unsupported row must be removed, got {saved}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
