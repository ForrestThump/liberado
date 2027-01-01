//! Fast / No-tools Speech Mode turn (`POST /api/voice/fast-turn`).
//!
//! Streams directly from the ordered `[voice.llm]` OpenAI-compatible chain (e.g. local gaming PC
//! `qwen3.5:9b` -> Google Gemini -> OpenRouter), falling back to `state.utility_provider` /
//! `state.provider` when `[voice.llm]` is empty or unavailable. Persists both user and assistant
//! turns into `SessionStore` so the conversation stays durable in `liberado.db` / Chat.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use liberado_config::VoiceLlmProvider;
use liberado_conversation_store::{Author, ConversationStore, NewConversation, NewNode, Ulid};
use liberado_provider::{CompletionRequest, Message, Provider, Role};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use crate::state::AppState;

use super::chat::keep_alive;
use super::voice_stt::{join_endpoint, resolve_env_key};

const MAX_FAST_HISTORY_MSGS: usize = 16;

#[derive(Debug, Deserialize)]
pub struct FastTurnRequest {
    pub message: String,
    #[serde(default)]
    pub session: Option<Ulid>,
    #[serde(default)]
    pub incognito: bool,
}

/// Stateful filter that strips `<think>...</think>` reasoning spans from streamed LLM deltas
/// (such as Qwen3/Qwen3.5 thinking output) so spoken replies stay concise and natural.
#[derive(Debug, Default)]
pub(super) struct ThinkFilter {
    in_think: bool,
    pending: String,
}

impl ThinkFilter {
    pub(super) fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let mut out = String::new();
        loop {
            if self.in_think {
                if let Some(end) = self.pending.find("</think>") {
                    self.pending.drain(..end + "</think>".len());
                    self.in_think = false;
                } else {
                    keep_tail(&mut self.pending, "</think>".len() - 1);
                    break;
                }
            } else if let Some(start) = self.pending.find("<think>") {
                out.push_str(&self.pending[..start]);
                self.pending.drain(..start + "<think>".len());
                self.in_think = true;
            } else {
                let safe = safe_emit_len(&self.pending, "<think>");
                out.push_str(&self.pending[..safe]);
                self.pending.drain(..safe);
                break;
            }
        }
        out
    }

    pub(super) fn finish(&mut self) -> String {
        if self.in_think {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

fn keep_tail(buf: &mut String, keep_bytes: usize) {
    if buf.len() <= keep_bytes {
        return;
    }
    let mut cut = buf.len() - keep_bytes;
    while cut < buf.len() && !buf.is_char_boundary(cut) {
        cut += 1;
    }
    buf.drain(..cut);
}

fn safe_emit_len(buf: &str, needle: &str) -> usize {
    let max_prefix = needle.len().saturating_sub(1).min(buf.len());
    for len in (1..=max_prefix).rev() {
        let start = buf.len() - len;
        if buf.is_char_boundary(start) && needle.starts_with(&buf[start..]) {
            return start;
        }
    }
    buf.len()
}

pub(super) fn extract_sse_delta(line: &str) -> Option<String> {
    let data = line.trim().strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let val: Value = serde_json::from_str(data).ok()?;
    val.get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get("content"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn sse_event(name: &str, data: Value) -> Result<Event, Infallible> {
    Ok(Event::default().event(name).data(data.to_string()))
}

async fn resolve_fast_session(
    state: &AppState,
    requested: Option<Ulid>,
    incognito: bool,
    message: &str,
) -> Result<(Option<Ulid>, Vec<Message>), String> {
    if incognito {
        return Ok((None, Vec::new()));
    }
    let session_id = match requested {
        Some(id) => id,
        None => {
            let title = liberado_main_agent::default_conversation_title(message);
            state
                .sessions
                .create(NewConversation {
                    title: Some(title),
                    ..Default::default()
                })
                .await
                .map_err(|e| format!("could not open conversation: {e}"))?
                .id
        }
    };
    let nodes = state
        .sessions
        .leaf_path(session_id, None)
        .await
        .map_err(|e| format!("could not load conversation history: {e}"))?;
    let parent_id = nodes.last().map(|n| n.id);
    let mut history: Vec<Message> = nodes
        .into_iter()
        .map(|n| n.message)
        .filter(|m| matches!(m.role, Role::User | Role::Assistant))
        .collect();
    if history.len() > MAX_FAST_HISTORY_MSGS {
        let keep_from = history.len() - MAX_FAST_HISTORY_MSGS;
        history.drain(..keep_from);
    }
    state
        .sessions
        .append(
            session_id,
            NewNode {
                parent_id,
                author: Author::User,
                message: Message::user(message),
                model: None,
                reasoning: None,
            },
        )
        .await
        .map_err(|e| format!("could not save user message: {e}"))?;
    Ok((Some(session_id), history))
}

async fn persist_fast_reply(state: &AppState, session_id: Option<Ulid>, reply: &str, model: &str) {
    let Some(id) = session_id else {
        return;
    };
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return;
    }
    let parent_id = state
        .sessions
        .leaf_path(id, None)
        .await
        .ok()
        .and_then(|nodes| nodes.last().map(|n| n.id));
    let _ = state
        .sessions
        .append(
            id,
            NewNode {
                parent_id,
                author: Author::Assistant,
                message: Message::assistant(trimmed),
                model: Some(model.to_string()),
                reasoning: None,
            },
        )
        .await;
}

fn build_openai_messages(hint: &str, history: &[Message], user_msg: &str) -> Vec<Value> {
    let mut msgs = Vec::with_capacity(history.len() + 2);
    msgs.push(json!({ "role": "system", "content": hint }));
    for m in history {
        let role = match m.role {
            Role::User => "user",
            Role::Assistant => "assistant",
            _ => continue,
        };
        if !m.content.trim().is_empty() {
            msgs.push(json!({ "role": role, "content": m.content }));
        }
    }
    msgs.push(json!({ "role": "user", "content": user_msg }));
    msgs
}

async fn stream_one_llm(
    provider: &VoiceLlmProvider,
    messages: &[Value],
    tx: &mpsc::Sender<Result<Event, Infallible>>,
) -> Result<String, String> {
    let url = join_endpoint(&provider.base_url, "chat/completions");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(provider.timeout_secs.max(1)))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let body = json!({
        "model": provider.model,
        "messages": messages,
        "stream": true,
        "max_tokens": 350,
        "temperature": 0.7,
        "reasoning_effort": "none",
    });
    let mut req = client.post(&url).json(&body);
    if let Some(key) = resolve_env_key(provider.api_key_env.as_deref()) {
        req = req.bearer_auth(key);
    } else if provider
        .api_key_env
        .as_deref()
        .is_some_and(|e| !e.trim().is_empty())
    {
        return Err(format!("{} API key env not set", provider.name));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("{} LLM connect failed: {e}", provider.name))?;
    if !resp.status().is_success() {
        return Err(format!("{} LLM HTTP {}", provider.name, resp.status()));
    }
    let _ = tx
        .send(sse_event(
            "meta",
            json!({ "provider": provider.name, "model": provider.model }),
        ))
        .await;

    let mut stream = resp.bytes_stream();
    let mut line_buf = String::new();
    let mut filter = ThinkFilter::default();
    let mut full = String::new();
    while let Some(chunk_res) = stream.next().await {
        let bytes = chunk_res.map_err(|e| format!("{} stream error: {e}", provider.name))?;
        line_buf.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(nl) = line_buf.find('\n') {
            let line = line_buf[..nl].to_string();
            line_buf.drain(..=nl);
            if let Some(delta) = extract_sse_delta(&line) {
                let clean = filter.push(&delta);
                if !clean.is_empty() {
                    full.push_str(&clean);
                    let _ = tx.send(sse_event("token", json!({ "text": clean }))).await;
                }
            }
        }
    }
    let tail = filter.finish();
    if !tail.is_empty() {
        full.push_str(&tail);
        let _ = tx.send(sse_event("token", json!({ "text": tail }))).await;
    }
    if full.trim().is_empty() {
        return Err(format!("{} returned empty reply", provider.name));
    }
    Ok(full)
}

async fn fallback_to_daemon_provider(
    provider: &Arc<dyn Provider>,
    hint: &str,
    history: &[Message],
    user_msg: &str,
    tx: &mpsc::Sender<Result<Event, Infallible>>,
) -> Result<(String, String), String> {
    let mut msgs = Vec::with_capacity(history.len() + 2);
    msgs.push(Message::system(hint));
    msgs.extend(history.iter().cloned());
    msgs.push(Message::user(user_msg));
    let req = CompletionRequest::new(msgs).with_max_tokens(350);
    let resp = provider
        .complete(req)
        .await
        .map_err(|e| format!("fallback LLM failed: {e}"))?;
    let mut filter = ThinkFilter::default();
    let raw = resp.content.as_deref().unwrap_or("");
    let mut clean = filter.push(raw);
    clean.push_str(&filter.finish());
    let model = provider.model();
    let _ = tx
        .send(sse_event(
            "meta",
            json!({ "provider": "daemon", "model": model }),
        ))
        .await;
    if !clean.is_empty() {
        let _ = tx.send(sse_event("token", json!({ "text": clean }))).await;
    }
    Ok((clean, model))
}

/// Fast / No-tools voice conversation turn (SSE stream).
pub async fn voice_fast_turn(
    State(state): State<Arc<AppState>>,
    Json(req): Json<FastTurnRequest>,
) -> Response {
    let msg = req.message.trim().to_string();
    if msg.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "message must not be empty" })),
        )
            .into_response();
    }
    let (session_id, history) =
        match resolve_fast_session(&state, req.session, req.incognito, &msg).await {
            Ok(res) => res,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": err })),
                )
                    .into_response();
            }
        };
    let (tx, rx) = mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        if let Some(id) = session_id {
            let _ = tx
                .send(sse_event("session", json!({ "id": id.to_string() })))
                .await;
        }
        let hint = state.config.topology.voice.system_prompt_hint.clone();
        let oai_msgs = build_openai_messages(&hint, &history, &msg);
        let mut last_err = "no fast voice LLM provider available".to_string();
        for p in &state.config.topology.voice.llm {
            let started = std::time::Instant::now();
            match stream_one_llm(p, &oai_msgs, &tx).await {
                Ok(reply) => {
                    tracing::info!(
                        provider = %p.name,
                        model = %p.model,
                        chars = reply.len(),
                        latency_ms = started.elapsed().as_millis() as u64,
                        "fast voice LLM completed"
                    );
                    persist_fast_reply(&state, session_id, &reply, &p.model).await;
                    let _ = tx
                        .send(sse_event(
                            "session_finished",
                            json!({ "status": "completed" }),
                        ))
                        .await;
                    return;
                }
                Err(err) => {
                    tracing::warn!(
                        provider = %p.name,
                        model = %p.model,
                        latency_ms = started.elapsed().as_millis() as u64,
                        error = %err,
                        "fast voice LLM failed; trying next fallback"
                    );
                    last_err = err;
                }
            }
        }
        if let Some(fallback) = state.utility_provider.as_ref().or(state.provider.as_ref()) {
            let started = std::time::Instant::now();
            match fallback_to_daemon_provider(fallback, &hint, &history, &msg, &tx).await {
                Ok((reply, model)) => {
                    tracing::info!(
                        provider = "daemon-fallback",
                        model = %model,
                        chars = reply.len(),
                        latency_ms = started.elapsed().as_millis() as u64,
                        "fast voice LLM completed"
                    );
                    persist_fast_reply(&state, session_id, &reply, &model).await;
                    let _ = tx
                        .send(sse_event(
                            "session_finished",
                            json!({ "status": "completed" }),
                        ))
                        .await;
                    return;
                }
                Err(err) => last_err = err,
            }
        }
        let _ = tx
            .send(sse_event("failed", json!({ "message": last_err })))
            .await;
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(keep_alive())
        .into_response()
}
