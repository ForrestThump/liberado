//! Conversation history reads, default title seeding, context compaction, and tail persistence.

use super::*;

impl ChatSessions {
    /// Every conversation header, newest first — the sidebar listing.
    ///
    /// Lazy backfill: if a header still has no title but history has a user message, persist the
    /// first-line default once so the sidebar is scannable without waiting for another turn.
    pub async fn list(&self) -> SessionResult<Vec<ConversationHeader>> {
        let mut headers = self.store.list().await?;
        for h in &mut headers {
            if h.title.is_some() {
                continue;
            }
            if let Some(title) = self.derive_default_title_from_history(h.id).await? {
                // Best-effort persist; still return the derived title for this list response.
                let _ = self.store.set_title(h.id, title.clone()).await;
                h.title = Some(title);
            }
        }
        Ok(headers)
    }

    /// The ordered message history of a session (system prompt first), for rendering a reopened
    /// conversation.
    ///
    /// Shows the **full** transcript — compaction never deletes, so everything a compaction elided
    /// from the model's view is still here, marker included. The one thing dropped is compaction's
    /// re-appended tail *copies* ([`COMPACTION_TAIL_AUTHOR`]): their originals are already on the
    /// log before the marker, so rendering both would repeat the last `keep_recent_turns` turns
    /// after every compaction.
    pub async fn history(&self, session: Ulid) -> SessionResult<Vec<Message>> {
        Ok(self
            .history_nodes(session)
            .await?
            .into_iter()
            .map(|n| n.message)
            .collect())
    }

    /// Leaf-path transcript nodes (compaction tail copies dropped), including per-node model stamps.
    ///
    /// Prefer this over [`history`](Self::history) when a caller needs provenance that lives on the
    /// node rather than the provider [`Message`] (today: which model ran a turn).
    pub async fn history_nodes(&self, session: Ulid) -> SessionResult<Vec<MessageNode>> {
        let nodes = self.store.leaf_path(session, None).await?;
        Ok(nodes
            .into_iter()
            .filter(|n| !n.author.is_compaction_tail_copy())
            .collect())
    }

    /// Whether this conversation's last turn never produced a reply.
    ///
    /// True when the transcript ends on the human's message and nothing is running for it. The
    /// honest reading of that state is "a turn was started and did not finish" — the daemon was
    /// restarted mid-inference, or the turn was cancelled. A failed turn writes an error note,
    /// so this stays false after a provider error.
    ///
    /// Derived rather than recorded, because the alternative is a durable "turn in flight" flag that
    /// has to be cleared on every exit path including the ones that do not run (a killed process
    /// clears nothing), and a flag that lies after a crash is worse than no flag. The transcript
    /// already knows: a question with no answer under it is exactly the condition.
    ///
    /// Filters on [`Author`], never `message.role` — the same rule the model derivation follows. A
    /// tool result and a subagent handoff both carry non-user roles but neither ends a turn.
    ///
    /// Callers must pair this with [`turn_running`](Self::turn_running): while a turn is in flight
    /// the transcript *also* ends on the human's message, and reporting that as incomplete would
    /// call every live turn dead.
    pub async fn last_turn_unanswered(&self, session: Ulid) -> bool {
        if self.turn_running(session) {
            return false;
        }
        match self.history_nodes(session).await {
            Ok(nodes) => nodes
                .iter()
                .rev()
                .find(|n| !matches!(n.author, Author::System))
                .is_some_and(|n| matches!(n.author, Author::User)),
            // An unreadable log is not evidence of an unanswered turn. Say nothing rather than
            // decorate a conversation we could not read.
            Err(_) => false,
        }
    }

    // ── private helpers ──────────────────────────────────────────────────────

    /// If the header has no title yet, write the first-line default from `user`. Never overwrites
    /// an agent- or user-set title.
    pub(super) async fn maybe_seed_default_title(
        &self,
        session: Ulid,
        user: &str,
    ) -> SessionResult<()> {
        let header = self.store.header(session).await?;
        if header.title.is_some() {
            return Ok(());
        }
        let title = default_conversation_title(user);
        if title.is_empty() {
            return Ok(());
        }
        self.store.set_title(session, title).await?;
        Ok(())
    }

    /// First user message → default title, or `None` if history has no usable user text.
    pub(super) async fn derive_default_title_from_history(
        &self,
        session: Ulid,
    ) -> SessionResult<Option<String>> {
        let history = self.history(session).await?;
        let Some(user) = history.iter().find(|m| m.role == Role::User) else {
            return Ok(None);
        };
        let title = default_conversation_title(&user.content);
        if title.is_empty() {
            Ok(None)
        } else {
            Ok(Some(title))
        }
    }

    /// Get-or-insert the per-session turn lock, so two turns on the same conversation serialize
    /// (and never interleave their appends) while different conversations run concurrently.
    pub(super) fn session_lock(&self, session: Ulid) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks
            .entry(session)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Rehydrate a session's current leaf path as the **model-visible** node view, alongside the
    /// id of the leaf node — the parent the turn's first new message will hang off of.
    ///
    /// Applies the compaction elision rule: everything strictly between the system root and the
    /// *latest* [`COMPACTION_AUTHOR`] marker is dropped from the view (it stays on disk — rendered
    /// history via [`history`](Self::history) and `chat-search` see the full transcript). The leaf
    /// id is unaffected: elision only drops middle nodes, never the suffix.
    pub(super) async fn load(
        &self,
        session: Ulid,
    ) -> SessionResult<(Vec<MessageNode>, Option<Ulid>)> {
        let nodes = self.store.leaf_path(session, None).await?;
        let parent_leaf = nodes.last().map(|n| n.id);
        let visible = turn_failure::strip_failed_turns(elide_before_latest_marker(nodes));
        Ok((visible, parent_leaf))
    }

    /// Compact `nodes` if warranted, returning the [`Conversation`] to run the turn over and the
    /// parent the turn's first new message hangs off of. Unchanged inputs pass through untouched.
    ///
    /// Ask the summarizer for a compacted digest of the elided span. Any failure (provider
    /// error or empty reply) is logged and yields `None` — the run proceeds uncompacted.
    pub(super) async fn summarize_elided(
        engine: &CompactionEngine,
        elided: &[Message],
    ) -> Option<String> {
        let request = compaction::summary_request(elided, &engine.config);
        match engine.provider.complete(request).await {
            Ok(resp) => match resp.content.filter(|c| !c.trim().is_empty()) {
                Some(text) => Some(text),
                None => {
                    tracing::warn!(
                        "chat compaction: summarizer returned empty — running uncompacted"
                    );
                    None
                }
            },
            Err(e) => {
                tracing::warn!(error = %e, "chat compaction: summarizer failed — running uncompacted");
                None
            }
        }
    }

    /// Append the compaction marker, then re-append the kept tail verbatim. Returns the
    /// in-memory view (always complete — a store blip must never strip the tail from the
    /// conversation the model is about to run), the last durable parent, and the count of tail
    /// appends that failed.
    pub(super) async fn persist_compacted_view(
        store: &Arc<dyn ConversationStore>,
        session: Ulid,
        parent_leaf: Option<Ulid>,
        marker: Message,
        tail: &[MessageNode],
        messages: &[Message],
    ) -> (Vec<Message>, Option<Ulid>, usize) {
        // The marker is durable before any tail copy: a crash between the two leaves a
        // marker-only suffix, which is a valid (if short) compaction.
        let mut parent = match store
            .append(
                session,
                NewNode {
                    parent_id: parent_leaf,
                    author: Author::Named(COMPACTION_AUTHOR.into()),
                    message: marker.clone(),
                    model: None,
                    reasoning: None,
                },
            )
            .await
        {
            Ok(node) => Some(node.id),
            Err(e) => {
                tracing::warn!(error = %e, "chat compaction: marker append failed — running uncompacted");
                return (messages.to_vec(), parent_leaf, 0);
            }
        };
        let mut view: Vec<Message> = vec![messages[0].clone(), marker];
        let mut tail_persist_failures: usize = 0;
        // Do not stop re-appending after the first failure: parent stays at the last successful
        // node, so later successes still form a linear chain.
        for tail_node in tail {
            match store
                .append(
                    session,
                    NewNode {
                        parent_id: parent,
                        author: Author::Named(COMPACTION_TAIL_AUTHOR.into()),
                        message: tail_node.message.clone(),
                        model: None,
                        reasoning: None,
                    },
                )
                .await
            {
                Ok(node) => parent = Some(node.id),
                Err(e) => {
                    tail_persist_failures += 1;
                    tracing::error!(
                        error = %e,
                        failures = tail_persist_failures,
                        "chat compaction: tail re-append failed — keeping full in-memory tail for this turn and continuing remaining appends"
                    );
                }
            }
            view.push(tail_node.message.clone());
        }
        (view, parent, tail_persist_failures)
    }

    /// The full sequence is defined by the `crate::compaction` module and this method. Every
    /// failure mode degrades to *running uncompacted* — a missing summary must never cost the human
    /// their turn.
    pub(super) async fn maybe_compact(
        &self,
        session: Ulid,
        nodes: Vec<MessageNode>,
        parent_leaf: Option<Ulid>,
        incoming_user: &str,
        // Model this turn already resolved (same as the stamp on the user node). Drives the
        // per-conversation threshold — never a second independent lookup that could disagree.
        turn_model: Option<&str>,
    ) -> (Conversation, Option<Ulid>) {
        // Model-visible view: the persisted form, optionally date-prefixed on prior user
        // messages (see `model_view_messages`). Persisted nodes and `history()` /
        // `history_nodes()` are untouched.
        let messages: Vec<Message> = self.model_view_messages(&nodes);
        let pass_through = || (Conversation::from_history(messages.clone()), parent_leaf);

        let Some(engine) = &self.compaction else {
            return pass_through();
        };
        if !engine.config.enabled {
            return pass_through();
        }

        // Threshold tracks *this* conversation's model — not a process-wide face-model number.
        let trigger_tokens = engine
            .triggers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .for_model(turn_model);

        let estimate = compaction::estimate_tokens(&messages)
            + compaction::estimate_tokens(&[Message::user(incoming_user)]);
        if estimate <= trigger_tokens {
            return pass_through();
        }

        let Some(boundary) =
            compaction::elision_boundary(&messages, engine.config.keep_recent_turns)
        else {
            // Over the trigger but nothing elidable (e.g. one enormous turn): compaction can't
            // help — proceed and let the provider/budget surface the real limit.
            tracing::debug!(
                estimate,
                trigger = trigger_tokens,
                model = turn_model.unwrap_or("(daemon-default)"),
                "chat compaction: over trigger but nothing elidable"
            );
            return pass_through();
        };

        let elided: Vec<Message> = messages[1..boundary].to_vec(); // skip the system root at 0
        let tail: &[MessageNode] = &nodes[boundary..];
        let Some(summary) = Self::summarize_elided(engine, &elided).await else {
            return pass_through();
        };

        // Persist the compacted view: marker off the pre-compaction leaf, then the tail re-appended
        // verbatim (original authors/content, fresh ids) so the view is a contiguous log suffix —
        // see the plan doc's "persisted-marker model" for why the tail is copied, not referenced.
        let marker = compaction::marker_message(&summary);
        let (view, parent, tail_persist_failures) = Self::persist_compacted_view(
            &self.store,
            session,
            parent_leaf,
            marker,
            tail,
            &messages,
        )
        .await;
        if tail_persist_failures > 0 {
            tracing::error!(
                failures = tail_persist_failures,
                tail_messages = tail.len(),
                "chat compaction: incomplete persisted tail after marker write; this turn's view is complete but the next load may miss unpersisted tail messages"
            );
        }

        tracing::info!(
            estimate_before = estimate,
            elided_messages = elided.len(),
            tail_messages = tail.len(),
            "chat context compacted"
        );
        (Conversation::from_history(view), parent)
    }

    /// Append a turn's new messages as a linear chain off `parent`, threading each appended node's
    /// id as the next one's parent so the on-disk DAG stays a straight line for a linear chat.
    /// Write the human's message the moment it arrives, before any inference runs, and return the
    /// node it became so the turn's replies chain onto it.
    ///
    /// This is the one exception to persist-on-success (see the module docs), and it exists because
    /// the rule had an asymmetric cost. A turn that never finishes — the browser tab switched away,
    /// the phone slept, the connection dropped — used to write nothing, which threw away the only
    /// part of the exchange that cannot be regenerated: what the person typed. Observed live
    /// 2026-08-01: a conversation whose log held a header, a system prompt, and a title *derived
    /// from* a user message that was never stored, so the sidebar advertised a chat with no content.
    ///
    /// The property persist-on-success actually protects is transcript coherence — never an
    /// assistant `tool_calls` with no matching results. A lone user message does not threaten that:
    /// it is an unanswered question, which is a legal transcript and a true account of what
    /// happened. The assistant/tool tail still lands only on success.
    /// `model` is the one this turn was dispatched to — the *intent*, stamped before the answer
    /// exists. It is what makes a model choice durable the instant a turn starts: an abandoned turn
    /// writes no assistant node, so a pick recorded only on the reply would evaporate with it.
    pub(super) async fn persist_user_message(
        &self,
        session: Ulid,
        user: &str,
        parent: Option<Ulid>,
        model: Option<String>,
    ) -> SessionResult<Option<Ulid>> {
        let message = Message::user(user);
        let node = self
            .store
            .append(
                session,
                NewNode {
                    parent_id: parent,
                    author: Author::from_role(message.role),
                    message,
                    model,
                    reasoning: None,
                },
            )
            .await?;
        Ok(Some(node.id))
    }

    /// `model` is what actually answered. Stamped on **assistant** nodes only — a tool result is
    /// produced by an MCP, not by a model, and marking it would make the derivation read back a
    /// model for a turn no model spoke in.
    pub(super) async fn persist_tail(
        &self,
        session: Ulid,
        new: &[Message],
        mut parent: Option<Ulid>,
        model: Option<String>,
        reasoning: Vec<Option<String>>,
    ) -> SessionResult<()> {
        let mut pending = reasoning.into_iter();
        for msg in new {
            let author = Author::from_role(msg.role);
            let stamp = matches!(author, Author::Assistant)
                .then(|| model.clone())
                .flatten();
            let reasoning = reasoning_stamp::next_for(msg.role, &mut pending);
            let node = self
                .store
                .append(
                    session,
                    NewNode {
                        parent_id: parent,
                        author,
                        message: msg.clone(),
                        model: stamp,
                        reasoning,
                    },
                )
                .await?;
            parent = Some(node.id);
        }
        Ok(())
    }
}

/// A turn's tail with the leading user message dropped, because it is already durable —
/// [`ChatSessions::persist_user_message`] wrote it before the turn ran.
///
/// Every path into a turn (`Conversation::turn`, `turn_stream`, `answer`) pushes the user's message
/// first, and `turn_tail` already accounts for transient system injections, so the head of the tail
/// is that message. If it somehow is not, the whole tail is kept: a duplicated message is a visible,
/// recoverable annoyance, and a dropped one is silent data loss.
pub(super) fn tail_after_user(tail: &[Message]) -> &[Message] {
    match tail.split_first() {
        Some((first, rest)) if first.role == Role::User => rest,
        _ => tail,
    }
}

/// The model-visible view of a leaf path: the system root plus everything from the **latest**
/// compaction marker onward. Everything strictly between them was summarized into that marker and
/// would otherwise be paid for, in tokens, on every single turn forever. Identity when no marker
/// exists. The marker node itself is kept — it carries the rolling summary.
///
/// Root handling: the path's first node is the conversation root (the system prompt `create`
/// wrote). A marker at index 0 is impossible (the root is authored `System`, never
/// [`COMPACTION_AUTHOR`]), so keeping `nodes[0]` never keeps a marker by accident.
pub(super) fn elide_before_latest_marker(nodes: Vec<MessageNode>) -> Vec<MessageNode> {
    let marker = nodes
        .iter()
        .rposition(|n| matches!(&n.author, Author::Named(name) if name == COMPACTION_AUTHOR));
    match marker {
        Some(c) if c > 0 => {
            let mut view = Vec::with_capacity(nodes.len() - c + 1);
            view.push(nodes[0].clone());
            view.extend_from_slice(&nodes[c..]);
            view
        }
        _ => nodes,
    }
}
