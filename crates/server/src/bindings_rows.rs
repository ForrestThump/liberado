//! Stored chat bindings and retention when a session is gone.
//!
//! Routing reads `bindings` only. A row whose session no longer exists is dropped on load.

use std::future::Future;

use liberado_conversation_store::Ulid;

use super::{BindingKey, BindingState, StoredBinding};

impl BindingState {
    pub(super) fn stored_session(&self, key: &BindingKey) -> Option<Ulid> {
        self.bindings
            .iter()
            .find(|binding| binding.matches(key))
            .and_then(StoredBinding::session)
    }

    pub(super) fn key_for(&self, session: Ulid) -> Option<BindingKey> {
        let label = session.to_string();
        self.bindings
            .iter()
            .find(|binding| binding.session_id == label)
            .map(StoredBinding::key)
    }

    /// Returns whether the map changed.
    pub(super) fn assign(&mut self, key: &BindingKey, id: Option<Ulid>) -> bool {
        match id {
            Some(id) => self.store_session(key, id),
            None => self.clear_key(key),
        }
    }

    fn store_session(&mut self, key: &BindingKey, id: Ulid) -> bool {
        let label = id.to_string();
        match write_session(&mut self.bindings, key, &label) {
            Slot::Updated => true,
            Slot::Same => false,
            Slot::Missing => {
                self.bindings.push(new_row(key, &label));
                true
            }
        }
    }

    fn clear_key(&mut self, key: &BindingKey) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|binding| !binding.matches(key));
        before != self.bindings.len()
    }
}

enum Slot {
    Missing,
    Same,
    Updated,
}

fn write_session(rows: &mut [StoredBinding], key: &BindingKey, label: &str) -> Slot {
    let Some(row) = rows.iter_mut().find(|binding| binding.matches(key)) else {
        return Slot::Missing;
    };
    if row.session_id == label {
        return Slot::Same;
    }
    row.session_id = label.to_string();
    Slot::Updated
}

fn new_row(key: &BindingKey, label: &str) -> StoredBinding {
    StoredBinding {
        channel: key.channel,
        peer: key.peer.clone(),
        bot: key.bot.clone(),
        session_id: label.to_string(),
    }
}

pub(super) struct Retained {
    pub(super) bindings: Vec<StoredBinding>,
    pub(super) changed: bool,
}

pub(super) async fn retain_valid<F, Fut>(bindings: Vec<StoredBinding>, is_valid: &F) -> Retained
where
    F: Fn(Ulid) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut retained = Retained {
        bindings: Vec::new(),
        changed: false,
    };
    for binding in bindings {
        if session_still_valid(&binding, is_valid).await {
            retained.bindings.push(binding);
            continue;
        }
        retained.changed = true;
        tracing::info!(
            session = %binding.session_id,
            channel = binding.channel.as_str(),
            "dropping channel binding whose session is gone"
        );
    }
    retained
}

async fn session_still_valid<F, Fut>(binding: &StoredBinding, is_valid: &F) -> bool
where
    F: Fn(Ulid) -> Fut,
    Fut: Future<Output = bool>,
{
    match binding.session() {
        Some(id) => is_valid(id).await,
        None => false,
    }
}
