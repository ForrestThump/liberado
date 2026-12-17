//! Chat conversation mutation methods.

use liberado_conversation_store::Ulid;

use super::{ChatSessions, SessionResult};

impl ChatSessions {
    /// Permanently delete a conversation. Thin passthrough: the store owns the semantics (see
    /// [`ConversationStore::delete`](liberado_conversation_store::ConversationStore::delete)) and
    /// there is no cached conversation state here to invalidate — every turn rehydrates from the
    /// store.
    pub async fn delete(&self, id: Ulid) -> SessionResult<()> {
        self.store.delete(id).await?;
        Ok(())
    }

    /// Set the title of a conversation. Idempotent — subsequent calls overwrite the same field.
    ///
    /// Intended writers: first-line default seed, future flash-title agent, HTTP `PATCH`,
    /// future `/title` slash command. Always overwrites; never blocked by the default seed
    /// (seed only runs when the current title is `None`).
    pub async fn set_title(&self, session: Ulid, title: String) -> SessionResult<()> {
        self.store.set_title(session, title).await?;
        Ok(())
    }

    /// Set the chat's project, its pending model, or both.
    pub async fn set_chat_meta(
        &self,
        session: Ulid,
        update: liberado_conversation_store::ChatMetaUpdate,
    ) -> SessionResult<()> {
        self.store.set_chat_meta(session, update).await?;
        Ok(())
    }
}
