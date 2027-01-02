//! PWA voice capture (`POST /api/voice/transcribe`) and structured brain-dump filing
//! (`POST /api/voice/brain-dump`).
//!
//! Server-side audio transcription uses Gemini multimodal audio (`gemini-2.5-flash`) gated and
//! metered through the shared `"gemini"` [`liberado_provider::SpendGuard`] bucket. Clients can
//! also pass plain text (typed or browser Web Speech API dictation) directly to `/api/voice/brain-dump`.

use std::sync::Arc;
#[cfg(test)]
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use liberado_common::{UserTimezone, UtcStamp, WriteProvenance};
use liberado_life::{
    AppendDailyNoteRequest, CreateReminderRequest, CreateTaskRequest, LifeService,
};
use liberado_provider::{CompletionRequest, Message, Provider, SpendGuard};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::tokens::Principal;
use crate::state::AppState;

use super::life::{life_err_response, provenance_for_principal, require_life};

const GEMINI_AUDIO_MODEL: &str = "gemini-3.5-flash-lite";
const MAX_AUDIO_BASE64_BYTES: usize = 12 * 1024 * 1024;
#[cfg(test)]
const TRANSCRIBE_TIMEOUT_SECS: u64 = 30;

const BRAIN_DUMP_SYSTEM_PROMPT: &str = "You extract structured items from a personal brain dump \
or note. Return ONLY a JSON object with keys \"tasks\", \"reminders\", and \"notes\":\n\
{\n\
  \"tasks\": [{\"text\": \"string\", \"due_date\": \"YYYY-MM-DD or null\"}],\n\
  \"reminders\": [{\"title\": \"string\", \"due_at\": \"RFC3339 UTC timestamp\"}],\n\
  \"notes\": [\"string\"]\n\
}\n\
Rules:\n\
- Prefer actionable tasks whenever the user states a need, goal, purchase, errand, decision, \
or open question to verify (for example: 'I need to buy oil and filter, not sure which model' \
-> concrete tasks to verify the specs and buy the items).\n\
- Keep each task short, concrete, and self-contained (keep key specifics like model or store).\n\
- Put time-specific nudges (e.g. 'remind me at 3pm') in reminders with an exact RFC3339 UTC due_at.\n\
- Put only pure reference facts or reflections with no implied action in notes.\n\
- Never invent items unrelated to what the user said. Return valid JSON only.";

#[derive(Debug, Deserialize)]
pub struct TranscribeRequest {
    pub audio_base64: String,
    #[serde(default = "default_audio_mime")]
    pub mime_type: String,
}

fn default_audio_mime() -> String {
    "audio/webm".into()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TranscribeResponse {
    pub text: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
}

#[derive(Debug, Deserialize)]
pub struct BrainDumpRequest {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub audio_base64: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    /// When true, extract and create tasks/reminders from an existing note without appending
    /// duplicate note text back into the daily note.
    #[serde(default)]
    pub extract_only: bool,
    /// When true, read today's full daily note on the server instead of relying on a client
    /// excerpt. Implies `extract_only = true`.
    #[serde(default)]
    pub from_daily_note: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BrainDumpResponse {
    pub transcript: String,
    pub tasks_created: Vec<String>,
    pub reminders_created: Vec<String>,
    pub notes_appended: Vec<String>,
    #[serde(default)]
    pub skipped_duplicates: usize,
    pub summary: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Default, Deserialize)]
struct ExtractedDump {
    #[serde(default)]
    tasks: Vec<ExtractedTask>,
    #[serde(default)]
    reminders: Vec<ExtractedReminder>,
    #[serde(default)]
    notes: Vec<ExtractedNote>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ExtractedNote {
    Plain(String),
    Object { text: String },
}

impl ExtractedNote {
    fn as_str(&self) -> &str {
        match self {
            Self::Plain(s) | Self::Object { text: s } => s.as_str(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ExtractedTask {
    text: String,
    #[serde(default)]
    due_date: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ExtractedReminder {
    title: String,
    due_at: String,
}

pub(super) enum VoiceError {
    BadRequest(String),
    SpendBlocked(String),
    Unavailable(String),
    Upstream(String),
}

impl VoiceError {
    pub(super) fn detail(&self) -> &str {
        match self {
            Self::BadRequest(m)
            | Self::SpendBlocked(m)
            | Self::Unavailable(m)
            | Self::Upstream(m) => m.as_str(),
        }
    }

    pub(super) fn into_response(self) -> Response {
        let (status, msg) = match self {
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            Self::SpendBlocked(m) => (StatusCode::TOO_MANY_REQUESTS, m),
            Self::Unavailable(m) => (StatusCode::SERVICE_UNAVAILABLE, m),
            Self::Upstream(m) => (StatusCode::BAD_GATEWAY, m),
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

/// Transcribe an uploaded audio clip (`audio/webm`, `audio/mp4`, etc.) via the configured
/// `[voice.stt]` fallback chain (local OpenAI-compatible -> Gemini -> OpenRouter).
pub async fn voice_transcribe(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TranscribeRequest>,
) -> Response {
    match super::voice_stt::transcribe_with_fallback(&state, &req.audio_base64, &req.mime_type)
        .await
    {
        Ok(out) => (
            StatusCode::OK,
            Json(TranscribeResponse {
                text: out.text,
                model: out.model,
                provider: out.provider,
            }),
        )
            .into_response(),
        Err(err) => err.into_response(),
    }
}

/// Accept audio or plain text, extract tasks/reminders/notes, and persist them via `LifeService`.
pub async fn voice_brain_dump(
    State(state): State<Arc<AppState>>,
    principal: Option<Extension<Principal>>,
    Json(req): Json<BrainDumpRequest>,
) -> Response {
    let life = match require_life(&state) {
        Ok(l) => l,
        Err(err) => return life_err_response(err),
    };
    let extract_only = req.extract_only || req.from_daily_note;
    let transcript = match resolve_transcript(&state, life, &req).await {
        Ok(text) => text,
        Err(err) => return err.into_response(),
    };
    let prov = provenance_for_principal(principal.as_ref().map(|e| &e.0));
    let (extracted, source) = extract_dump_items(&state, &transcript, extract_only).await;
    let outcome = persist_dump(life, &extracted, &transcript, extract_only, source, &prov).await;
    (StatusCode::OK, Json(outcome)).into_response()
}

pub(super) fn gemini_api_key(state: &AppState) -> Option<String> {
    let env_name = state
        .config
        .topology
        .main_agent
        .tool_surfacing
        .api_key_env
        .trim();
    let key_env = if env_name.is_empty() {
        "GEMINI_API_KEY"
    } else {
        env_name
    };
    std::env::var(key_env)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

async fn resolve_transcript(
    state: &AppState,
    life: &LifeService,
    req: &BrainDumpRequest,
) -> Result<String, VoiceError> {
    if req.from_daily_note {
        let note = life
            .read_daily_note(None)
            .await
            .map_err(|e| VoiceError::Upstream(format!("could not read daily note: {e}")))?;
        let content = note.content.trim();
        if !note.exists || content.is_empty() {
            return Err(VoiceError::BadRequest("today's daily note is empty".into()));
        }
        return Ok(content.to_string());
    }
    if let Some(text) = req.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return Ok(text.to_string());
    }
    let Some(audio) = req
        .audio_base64
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
    else {
        return Err(VoiceError::BadRequest(
            "provide text, audio_base64, or from_daily_note".into(),
        ));
    };
    let mime = req.mime_type.as_deref().unwrap_or("audio/webm");
    super::voice_stt::transcribe_with_fallback(state, audio, mime)
        .await
        .map(|out| out.text)
}

pub(super) fn validate_audio_input<'a>(
    audio_b64: &'a str,
    mime: &'a str,
) -> Result<(&'a str, &'a str), VoiceError> {
    let trimmed = audio_b64.trim();
    if trimmed.is_empty() {
        return Err(VoiceError::BadRequest(
            "audio_base64 must not be empty".into(),
        ));
    }
    if trimmed.len() > MAX_AUDIO_BASE64_BYTES {
        return Err(VoiceError::BadRequest(
            "audio recording is too large (max 12 MB)".into(),
        ));
    }
    let clean_mime = mime.split(';').next().unwrap_or("").trim();
    if !clean_mime.starts_with("audio/") {
        return Err(VoiceError::BadRequest(format!(
            "unsupported audio mime_type '{mime}'"
        )));
    }
    Ok((trimmed, clean_mime))
}

#[cfg(test)]
async fn transcribe_audio_with_endpoint(
    endpoint: &str,
    api_key: Option<&str>,
    spend_guard: Option<&SpendGuard>,
    audio_b64: &str,
    mime: &str,
) -> Result<String, VoiceError> {
    let (data, clean_mime) = validate_audio_input(audio_b64, mime)?;
    let Some(key) = api_key else {
        return Err(VoiceError::Unavailable(
            "voice transcription requires GEMINI_API_KEY (or use browser dictation)".into(),
        ));
    };
    if let Some(guard) = spend_guard {
        guard
            .check_allowed("gemini", GEMINI_AUDIO_MODEL)
            .map_err(|blocked| VoiceError::SpendBlocked(blocked.to_string()))?;
    }
    let payload = json!({
        "contents": [{
            "parts": [
                { "text": "Transcribe this voice note verbatim. Return only the spoken words, no timestamps or commentary." },
                { "inline_data": { "mime_type": clean_mime, "data": data } }
            ]
        }]
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(TRANSCRIBE_TIMEOUT_SECS))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = client
        .post(endpoint)
        .header("x-goog-api-key", key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| VoiceError::Upstream(format!("transcription request failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(VoiceError::Upstream(format!(
            "transcription HTTP {}",
            resp.status()
        )));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| VoiceError::Upstream(format!("invalid transcription response: {e}")))?;
    record_gemini_audio_spend(spend_guard, data.len(), &body);
    extract_gemini_text(&body).ok_or_else(|| VoiceError::Upstream("empty transcription".into()))
}

pub(super) fn record_gemini_audio_spend(guard: Option<&SpendGuard>, b64_len: usize, body: &Value) {
    let Some(guard) = guard else {
        return;
    };
    let meta = body.get("usageMetadata").or_else(|| body.get("usage"));
    let fallback_in = ((b64_len / 64).max(32)).min(u32::MAX as usize) as u32;
    let prompt = meta
        .and_then(|u| u.get("promptTokenCount").or_else(|| u.get("prompt_tokens")))
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(fallback_in);
    let output = meta
        .and_then(|u| {
            u.get("candidatesTokenCount")
                .or_else(|| u.get("completion_tokens"))
        })
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(0);
    guard.record_usage("gemini", GEMINI_AUDIO_MODEL, prompt, 0, output);
}

pub(super) fn extract_gemini_text(body: &Value) -> Option<String> {
    let text = body
        .get("candidates")?
        .as_array()?
        .first()?
        .get("content")?
        .get("parts")?
        .as_array()?
        .iter()
        .filter_map(|p| p.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

async fn run_extraction_provider(
    provider: &dyn Provider,
    label: &str,
    user_prompt: &str,
) -> Option<ExtractedDump> {
    let mut req = CompletionRequest::new(vec![
        Message::system(BRAIN_DUMP_SYSTEM_PROMPT),
        Message::user(user_prompt),
    ]);
    req.temperature = Some(0.1);
    req.max_tokens = Some(2048);
    let resp = match provider.complete(req).await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!(role = label, error = %err, "brain-dump extraction failed");
            return None;
        }
    };
    let parsed = resp.content.as_deref().and_then(parse_extracted_dump);
    if parsed.is_none() {
        tracing::warn!(
            role = label,
            "brain-dump response did not parse into structured items"
        );
    }
    parsed
}

async fn extract_dump_items(
    state: &AppState,
    transcript: &str,
    extract_only: bool,
) -> (ExtractedDump, &'static str) {
    let tz = UserTimezone::parse(&state.config.topology.timezone)
        .unwrap_or_else(|_| UserTimezone::default_zone());
    let local_ctx = tz.context_line_at(UtcStamp::now());
    let mode_hint = if extract_only {
        "\nOnly extract actionable tasks and reminders from this existing note; leave notes empty."
    } else {
        ""
    };
    let user_prompt = format!("{local_ctx}{mode_hint}\n\nBrain dump:\n{transcript}");

    if let Some(utility) = state.utility_provider.as_ref()
        && let Some(parsed) =
            run_extraction_provider(utility.as_ref(), "utility", &user_prompt).await
    {
        return (parsed, "utility");
    }

    let primary_is_distinct = match (state.utility_provider.as_ref(), state.provider.as_ref()) {
        (Some(u), Some(p)) => !Arc::ptr_eq(u, p),
        (None, Some(_)) => true,
        _ => false,
    };
    if primary_is_distinct
        && let Some(primary) = state.provider.as_ref()
        && let Some(parsed) =
            run_extraction_provider(primary.as_ref(), "primary", &user_prompt).await
    {
        return (parsed, "provider");
    }

    (fallback_dump(transcript, extract_only), "fallback")
}

fn parse_extracted_dump(raw: &str) -> Option<ExtractedDump> {
    let trimmed = raw.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    let parsed: ExtractedDump = serde_json::from_str(unfenced)
        .or_else(|_| serde_json::from_str(extract_json_object(unfenced).unwrap_or("")))
        .ok()?;
    if parsed.tasks.is_empty() && parsed.reminders.is_empty() && parsed.notes.is_empty() {
        return None;
    }
    Some(parsed)
}

fn extract_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    (end > start).then(|| &text[start..=end])
}

fn looks_actionable(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CUES: &[&str] = &[
        "need to",
        "have to",
        "want to",
        "should ",
        "remember to",
        "don't forget",
        "buy ",
        "call ",
        "email ",
        "pay ",
        "fix ",
        "check ",
        "schedule ",
        "pick up",
        "order ",
        "finish ",
        "look up",
        "find out",
    ];
    CUES.iter().any(|cue| lower.contains(cue))
}

fn fallback_dump(transcript: &str, extract_only: bool) -> ExtractedDump {
    if extract_only {
        // Never invent one giant task from an entire existing note when the model is offline.
        return ExtractedDump::default();
    }
    let clean = transcript.trim().to_string();
    if looks_actionable(&clean) || (clean.len() <= 160 && !clean.contains('\n')) {
        ExtractedDump {
            tasks: vec![ExtractedTask {
                text: clean,
                due_date: None,
            }],
            ..Default::default()
        }
    } else {
        ExtractedDump {
            notes: vec![ExtractedNote::Plain(clean)],
            ..Default::default()
        }
    }
}

fn brain_dump_idempotency_key(kind: &str, text: &str, extra: Option<&str>) -> String {
    let normalized: String = text
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        .join(" ");
    let mut hasher = Sha256::new();
    hasher.update(kind.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalized.as_bytes());
    hasher.update(b"\0");
    if let Some(e) = extra.map(str::trim).filter(|s| !s.is_empty()) {
        hasher.update(e.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(19);
    hex.push_str("bd-");
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

async fn persist_tasks(
    life: &LifeService,
    tasks: &[ExtractedTask],
    prov: &WriteProvenance,
) -> (Vec<String>, usize) {
    let mut created = Vec::new();
    let mut duplicates = 0usize;
    for task in tasks {
        let text = task.text.trim();
        if text.is_empty() {
            continue;
        }
        let due_date = task.due_date.clone().filter(|d| !d.trim().is_empty());
        let key = brain_dump_idempotency_key("task", text, due_date.as_deref());
        let req = CreateTaskRequest {
            text: text.to_string(),
            due_date,
            scheduled_date: None,
            priority: None,
            note_path: None,
            idempotency_key: Some(key),
        };
        if let Ok(resp) = life.create_task(&req, prov).await {
            if resp.created {
                created.push(text.to_string());
            } else {
                duplicates += 1;
            }
        }
    }
    (created, duplicates)
}

fn persist_reminders(life: &LifeService, reminders: &[ExtractedReminder]) -> (Vec<String>, usize) {
    let mut created = Vec::new();
    let mut duplicates = 0usize;
    for rem in reminders {
        let title = rem.title.trim();
        if title.is_empty() {
            continue;
        }
        let due_at = rem.due_at.trim();
        let key = brain_dump_idempotency_key("reminder", title, Some(due_at));
        let req = CreateReminderRequest {
            title: title.to_string(),
            body: String::new(),
            due_at: due_at.to_string(),
            channel: None,
            target: None,
            idempotency_key: Some(key),
        };
        if let Ok(resp) = life.create_reminder(&req) {
            if resp.created {
                created.push(title.to_string());
            } else {
                duplicates += 1;
            }
        }
    }
    (created, duplicates)
}

async fn persist_notes(
    life: &LifeService,
    notes: &[ExtractedNote],
    prov: &WriteProvenance,
) -> Vec<String> {
    let mut appended = Vec::new();
    for note in notes {
        let line = note.as_str().trim();
        if line.is_empty() {
            continue;
        }
        let req = AppendDailyNoteRequest {
            text: format!("- {line}"),
            date: None,
            heading: None,
            idempotency_key: None,
        };
        if life.append_daily_note(&req, prov).await.is_ok() {
            appended.push(line.to_string());
        }
    }
    appended
}

async fn persist_dump(
    life: &LifeService,
    extracted: &ExtractedDump,
    transcript: &str,
    extract_only: bool,
    source: &str,
    prov: &WriteProvenance,
) -> BrainDumpResponse {
    let (tasks_created, task_dups) = persist_tasks(life, &extracted.tasks, prov).await;
    let (reminders_created, rem_dups) = persist_reminders(life, &extracted.reminders);
    let skipped_duplicates = task_dups + rem_dups;
    let mut notes_appended = if extract_only {
        Vec::new()
    } else {
        persist_notes(life, &extracted.notes, prov).await
    };

    // Never silently drop a fresh brain dump if every extracted item failed validation.
    if !extract_only
        && tasks_created.is_empty()
        && reminders_created.is_empty()
        && notes_appended.is_empty()
        && skipped_duplicates == 0
    {
        notes_appended =
            persist_notes(life, &[ExtractedNote::Plain(transcript.to_string())], prov).await;
    }

    let summary = format_dump_summary(
        tasks_created.len(),
        reminders_created.len(),
        notes_appended.len(),
        skipped_duplicates,
        extract_only,
        source,
    );
    BrainDumpResponse {
        transcript: transcript.to_string(),
        tasks_created,
        reminders_created,
        notes_appended,
        skipped_duplicates,
        summary,
        source: source.to_string(),
    }
}

fn format_dump_summary(
    tasks: usize,
    reminders: usize,
    notes: usize,
    skipped_duplicates: usize,
    extract_only: bool,
    source: &str,
) -> String {
    let mut parts = Vec::new();
    if tasks > 0 {
        parts.push(format!(
            "{tasks} {}",
            if tasks == 1 { "task" } else { "tasks" }
        ));
    }
    if reminders > 0 {
        parts.push(format!(
            "{reminders} {}",
            if reminders == 1 {
                "reminder"
            } else {
                "reminders"
            }
        ));
    }
    if notes > 0 {
        parts.push(format!(
            "{notes} {}",
            if notes == 1 { "note" } else { "notes" }
        ));
    }
    if parts.is_empty() {
        return empty_dump_summary(skipped_duplicates, extract_only, source);
    }
    if source == "fallback" {
        format!("Saved {} (offline fallback).", parts.join(", "))
    } else {
        format!("Saved {}.", parts.join(", "))
    }
}

fn empty_dump_summary(skipped_duplicates: usize, extract_only: bool, source: &str) -> String {
    if skipped_duplicates > 0 {
        return "All extracted items already exist.".into();
    }
    if extract_only && source == "fallback" {
        return "Could not extract tasks right now (model unavailable).".into();
    }
    if extract_only {
        "No actionable tasks found in note.".into()
    } else {
        "Nothing saved.".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use liberado_config::LifeConfig;
    use liberado_outbox::Outbox;
    use liberado_provider::{
        CompletionResponse, MockProvider, PricingCatalog, SpendBucketRule, SpendGuard,
    };
    use liberado_vault::Vault;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tower::ServiceExt;

    async fn spawn_mock_gemini_audio(response_body: Value) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bytes = serde_json::to_vec(&response_body).unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf).await;
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&bytes).await;
                let _ = stream.flush().await;
            }
        });
        format!("http://{addr}/v1beta/models/gemini-2.5-flash:generateContent")
    }

    #[tokio::test]
    async fn transcribe_meters_spend_and_blocks_at_gemini_cap() {
        let guard = SpendGuard::new_utc(
            vec![SpendBucketRule {
                bucket: "gemini".into(),
                monthly_limit_usd: 0.01,
                reset_day: 25,
                safety_multiplier: 1.0,
            }],
            PricingCatalog::default(),
            None,
        );
        let endpoint = spawn_mock_gemini_audio(json!({
            "candidates": [{ "content": { "parts": [{ "text": "Buy cat litter and pay electric bill" }] } }],
            "usageMetadata": { "promptTokenCount": 40_000, "candidatesTokenCount": 0 }
        }))
        .await;

        let text = transcribe_audio_with_endpoint(
            &endpoint,
            Some("test-key"),
            Some(&guard),
            "AAAA",
            "audio/webm;codecs=opus",
        )
        .await
        .ok()
        .expect("first transcription succeeds");
        assert_eq!(text, "Buy cat litter and pay electric bill");
        // 40k @ $0.30/1M = $0.012 > $0.01 cap -> bucket is now blocked!
        assert!(guard.statuses()[0].blocked);

        let blocked = transcribe_audio_with_endpoint(
            &endpoint,
            Some("test-key"),
            Some(&guard),
            "AAAA",
            "audio/webm",
        )
        .await;
        assert!(matches!(blocked, Err(VoiceError::SpendBlocked(_))));
    }

    #[tokio::test]
    async fn brain_dump_endpoint_extracts_and_persists_tasks_and_notes() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        std::fs::create_dir_all(&vault_dir).unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
        let vault = Vault::open("test", &vault_dir).await.unwrap();
        let life = Arc::new(LifeService::new(
            vault,
            Some(outbox),
            LifeConfig::default(),
            "UTC",
        ));

        let mock = Arc::new(MockProvider::new("mock-fast"));
        mock.push(CompletionResponse::text(
            r#"```json
{"tasks":[{"text":"Buy cat litter","due_date":null}],"reminders":[],"notes":["Clinic closes at 5pm"]}
```"#,
        ));

        let mut state = AppState::inert_for_test(Default::default());
        state.life = Some(Arc::clone(&life));
        state.provider = Some(mock);
        let app = axum::Router::new()
            .route(
                "/api/voice/brain-dump",
                axum::routing::post(voice_brain_dump),
            )
            .with_state(Arc::new(state));

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/voice/brain-dump")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"text":"Buy cat litter, also clinic closes at 5pm"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed: BrainDumpResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed.tasks_created, vec!["Buy cat litter"]);
        assert_eq!(parsed.notes_appended, vec!["Clinic closes at 5pm"]);
        assert_eq!(parsed.summary, "Saved 1 task, 1 note.");
    }

    #[tokio::test]
    async fn voice_error_maps_each_variant_to_expected_http_status() {
        let cases = [
            (
                VoiceError::BadRequest("bad".into()),
                StatusCode::BAD_REQUEST,
                "bad",
            ),
            (
                VoiceError::SpendBlocked("cap".into()),
                StatusCode::TOO_MANY_REQUESTS,
                "cap",
            ),
            (
                VoiceError::Unavailable("missing key".into()),
                StatusCode::SERVICE_UNAVAILABLE,
                "missing key",
            ),
            (
                VoiceError::Upstream("timeout".into()),
                StatusCode::BAD_GATEWAY,
                "timeout",
            ),
        ];
        for (err, expected_status, expected_msg) in cases {
            let resp = err.into_response();
            assert_eq!(resp.status(), expected_status);
            let body = axum::body::to_bytes(resp.into_body(), 1024 * 16)
                .await
                .unwrap();
            let parsed: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(parsed["error"], expected_msg);
        }

        assert!(matches!(
            validate_audio_input("   ", "audio/webm"),
            Err(VoiceError::BadRequest(_))
        ));
        assert!(matches!(
            validate_audio_input("AAAA", "text/plain"),
            Err(VoiceError::BadRequest(_))
        ));
    }

    #[tokio::test]
    async fn utility_provider_is_preferred_over_primary_for_brain_dump() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        std::fs::create_dir_all(&vault_dir).unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
        let vault = Vault::open("test", &vault_dir).await.unwrap();
        let life = Arc::new(LifeService::new(
            vault,
            Some(outbox),
            LifeConfig::default(),
            "UTC",
        ));

        let utility = Arc::new(MockProvider::new("ultra-cheap-flash"));
        utility.push(CompletionResponse::text(
            r#"{"tasks":[{"text":"Buy oil filter","due_date":null}],"reminders":[],"notes":[]}"#,
        ));
        let primary = Arc::new(MockProvider::new("expensive-primary"));
        primary.push(CompletionResponse::text(
            r#"{"tasks":[{"text":"Should not be used","due_date":null}],"reminders":[],"notes":[]}"#,
        ));

        let mut state = AppState::inert_for_test(Default::default());
        state.life = Some(Arc::clone(&life));
        state.utility_provider = Some(utility);
        state.provider = Some(primary);
        let app = axum::Router::new()
            .route(
                "/api/voice/brain-dump",
                axum::routing::post(voice_brain_dump),
            )
            .with_state(Arc::new(state));

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/voice/brain-dump")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"text":"I need to buy oil filter"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed: BrainDumpResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed.source, "utility");
        assert_eq!(parsed.tasks_created, vec!["Buy oil filter"]);
    }

    #[test]
    fn parse_and_fallback_handle_prose_wrapped_json_and_actionable_dumps() {
        let wrapped = "Sure! Here are your items:\n{\"tasks\":[{\"text\":\"Verify 2009 Camry oil weight\",\"due_date\":null}],\"reminders\":[],\"notes\":[{\"text\":\"Prefers Walmart\"},\"Plain note\"]}\nDone.";
        let parsed = parse_extracted_dump(wrapped).expect("extracts JSON from prose");
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].text, "Verify 2009 Camry oil weight");
        assert_eq!(parsed.notes.len(), 2);
        assert_eq!(parsed.notes[0].as_str(), "Prefers Walmart");
        assert_eq!(parsed.notes[1].as_str(), "Plain note");
        assert!(parse_extracted_dump("{\"tasks\":[],\"reminders\":[],\"notes\":[]}").is_none());

        let long_actionable = "I need to buy a filter and motor oil for my 2009 Toyota Camry 4 cylinder. I think I need 0W-20, but not sure. And not sure on the filter model. I want to buy them from Walmart though, unless somewhere else has it cheaper.";
        assert!(long_actionable.len() > 160);
        let dump = fallback_dump(long_actionable, false);
        assert_eq!(dump.tasks.len(), 1);
        assert!(dump.notes.is_empty());

        let long_reflection = "Today felt unusually calm in the morning after rain cooled the patio down for a few hours while the clouds drifted east across the neighborhood and birds stayed loud in the trees.";
        assert!(long_reflection.len() > 160);
        let note_dump = fallback_dump(long_reflection, false);
        assert!(note_dump.tasks.is_empty());
        assert_eq!(note_dump.notes.len(), 1);

        // Under extract_only, offline fallback never invents a mega-task from an existing note.
        let offline_extract = fallback_dump(long_actionable, true);
        assert!(offline_extract.tasks.is_empty());
        assert!(offline_extract.notes.is_empty());
    }

    #[tokio::test]
    async fn brain_dump_from_daily_note_is_idempotent_and_reads_full_note() {
        use base64::Engine as _;
        use liberado_outbox::NewSubscription;

        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("vault");
        std::fs::create_dir_all(&vault_dir).unwrap();
        let outbox = Arc::new(Outbox::open(&dir.path().join("liberado.db")).unwrap());
        outbox
            .upsert_subscription(
                &NewSubscription {
                    endpoint: "https://push.example.test/sub/1".into(),
                    p256dh: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([4u8; 65]),
                    auth: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7u8; 16]),
                    label: "test-phone".into(),
                },
                UtcStamp::now(),
            )
            .unwrap();
        let vault = Vault::open("test", &vault_dir).await.unwrap();
        let life = Arc::new(LifeService::new(
            vault,
            Some(outbox),
            LifeConfig::default(),
            "UTC",
        ));
        let prov = provenance_for_principal(None);
        life.append_daily_note(
            &AppendDailyNoteRequest {
                text: "- I need to buy oil and filter for my 2009 Camry, remind me at 3pm".into(),
                date: None,
                heading: None,
                idempotency_key: None,
            },
            &prov,
        )
        .await
        .unwrap();

        let mock = Arc::new(MockProvider::new("mock-fast"));
        let model_reply = r#"{"tasks":[{"text":"Verify 2009 Camry oil & filter spec","due_date":null},{"text":"Buy motor oil and filter","due_date":null}],"reminders":[{"title":"Check Camry oil filter at store","due_at":"2026-12-28T15:00:00Z"}],"notes":["Prefers Walmart if cheapest"]}"#;
        mock.push(CompletionResponse::text(model_reply));
        mock.push(CompletionResponse::text(model_reply));

        let mut state = AppState::inert_for_test(Default::default());
        state.life = Some(Arc::clone(&life));
        state.provider = Some(mock);
        let app = axum::Router::new()
            .route(
                "/api/voice/brain-dump",
                axum::routing::post(voice_brain_dump),
            )
            .with_state(Arc::new(state));

        // First extraction reads full daily note and creates 2 tasks + 1 reminder without duplicating note.
        let resp1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/voice/brain-dump")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"from_daily_note":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp1.status(), StatusCode::OK);
        let bytes1 = axum::body::to_bytes(resp1.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed1: BrainDumpResponse = serde_json::from_slice(&bytes1).unwrap();
        assert!(parsed1.transcript.contains("2009 Camry"));
        assert_eq!(parsed1.tasks_created.len(), 2);
        assert_eq!(parsed1.reminders_created.len(), 1);
        assert_eq!(parsed1.skipped_duplicates, 0);
        assert!(parsed1.notes_appended.is_empty());
        assert_eq!(parsed1.summary, "Saved 2 tasks, 1 reminder.");

        // Second extraction on the same note creates zero duplicates.
        let resp2 = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/voice/brain-dump")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"from_daily_note":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp2.status(), StatusCode::OK);
        let bytes2 = axum::body::to_bytes(resp2.into_body(), 1024 * 64)
            .await
            .unwrap();
        let parsed2: BrainDumpResponse = serde_json::from_slice(&bytes2).unwrap();
        assert!(parsed2.tasks_created.is_empty());
        assert!(parsed2.reminders_created.is_empty());
        assert_eq!(parsed2.skipped_duplicates, 3);
        assert_eq!(parsed2.summary, "All extracted items already exist.");

        assert_eq!(
            format_dump_summary(0, 0, 0, 0, true, "fallback"),
            "Could not extract tasks right now (model unavailable)."
        );
        assert_eq!(
            format_dump_summary(0, 0, 0, 0, true, "provider"),
            "No actionable tasks found in note."
        );
        assert_eq!(
            format_dump_summary(0, 0, 0, 0, false, "provider"),
            "Nothing saved."
        );
        assert_eq!(
            format_dump_summary(1, 2, 1, 0, false, "fallback"),
            "Saved 1 task, 2 reminders, 1 note (offline fallback)."
        );
    }
}
