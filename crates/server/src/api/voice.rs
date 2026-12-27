//! PWA voice capture (`POST /api/voice/transcribe`) and structured brain-dump filing
//! (`POST /api/voice/brain-dump`).
//!
//! Server-side audio transcription uses Gemini multimodal audio (`gemini-2.5-flash`) gated and
//! metered through the shared `"gemini"` [`liberado_provider::SpendGuard`] bucket. Clients can
//! also pass plain text (typed or browser Web Speech API dictation) directly to `/api/voice/brain-dump`.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use liberado_common::{UserTimezone, UtcStamp, WriteProvenance};
use liberado_life::{
    AppendDailyNoteRequest, CreateReminderRequest, CreateTaskRequest, LifeService,
};
use liberado_provider::{CompletionRequest, Message, SpendGuard};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::tokens::Principal;
use crate::state::AppState;

use super::life::{life_err_response, provenance_for_principal, require_life};

const GEMINI_AUDIO_MODEL: &str = "gemini-2.5-flash";
const GEMINI_AUDIO_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent";
const MAX_AUDIO_BASE64_BYTES: usize = 12 * 1024 * 1024;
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
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BrainDumpResponse {
    pub transcript: String,
    pub tasks_created: Vec<String>,
    pub reminders_created: Vec<String>,
    pub notes_appended: Vec<String>,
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
    notes: Vec<String>,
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

enum VoiceError {
    BadRequest(String),
    SpendBlocked(String),
    Unavailable(String),
    Upstream(String),
}

impl VoiceError {
    fn into_response(self) -> Response {
        let (status, msg) = match self {
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, m),
            Self::SpendBlocked(m) => (StatusCode::TOO_MANY_REQUESTS, m),
            Self::Unavailable(m) => (StatusCode::SERVICE_UNAVAILABLE, m),
            Self::Upstream(m) => (StatusCode::BAD_GATEWAY, m),
        };
        (status, Json(json!({ "error": msg }))).into_response()
    }
}

/// Transcribe an uploaded audio clip (`audio/webm`, `audio/mp4`, etc.) via Gemini audio.
pub async fn voice_transcribe(
    State(state): State<Arc<AppState>>,
    Json(req): Json<TranscribeRequest>,
) -> Response {
    let api_key = gemini_api_key(&state);
    match transcribe_audio_with_endpoint(
        GEMINI_AUDIO_ENDPOINT,
        api_key.as_deref(),
        state.spend_guard.as_deref(),
        &req.audio_base64,
        &req.mime_type,
    )
    .await
    {
        Ok(text) => (
            StatusCode::OK,
            Json(TranscribeResponse {
                text,
                model: GEMINI_AUDIO_MODEL.into(),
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
    let transcript = match resolve_transcript(&state, &req).await {
        Ok(text) => text,
        Err(err) => return err.into_response(),
    };
    let prov = provenance_for_principal(principal.as_ref().map(|e| &e.0));
    let (extracted, source) = extract_dump_items(&state, &transcript, req.extract_only).await;
    let outcome = persist_dump(
        life,
        &extracted,
        &transcript,
        req.extract_only,
        source,
        &prov,
    )
    .await;
    (StatusCode::OK, Json(outcome)).into_response()
}

fn gemini_api_key(state: &AppState) -> Option<String> {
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
    req: &BrainDumpRequest,
) -> Result<String, VoiceError> {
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
            "provide either text or audio_base64".into(),
        ));
    };
    let mime = req.mime_type.as_deref().unwrap_or("audio/webm");
    let api_key = gemini_api_key(state);
    transcribe_audio_with_endpoint(
        GEMINI_AUDIO_ENDPOINT,
        api_key.as_deref(),
        state.spend_guard.as_deref(),
        audio,
        mime,
    )
    .await
}

fn validate_audio_input<'a>(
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

fn record_gemini_audio_spend(guard: Option<&SpendGuard>, b64_len: usize, body: &Value) {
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

fn extract_gemini_text(body: &Value) -> Option<String> {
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

pub(crate) async fn gemini_flash_complete(
    state: &AppState,
    system_prompt: &str,
    user_prompt: &str,
    json_mode: bool,
    max_output_tokens: u32,
) -> Option<String> {
    let api_key = gemini_api_key(state)?;
    gemini_flash_generate_at(
        GEMINI_AUDIO_ENDPOINT,
        &api_key,
        state.spend_guard.as_deref(),
        system_prompt,
        user_prompt,
        json_mode,
        max_output_tokens,
    )
    .await
}

fn build_gemini_text_payload(
    system_prompt: &str,
    user_prompt: &str,
    json_mode: bool,
    max_output_tokens: u32,
) -> Value {
    let mut gen_cfg = json!({
        "temperature": 0.1,
        "maxOutputTokens": max_output_tokens,
        "thinkingConfig": { "thinkingBudget": 0 }
    });
    if json_mode {
        gen_cfg["responseMimeType"] = json!("application/json");
    }
    json!({
        "system_instruction": { "parts": [{ "text": system_prompt }] },
        "contents": [{ "role": "user", "parts": [{ "text": user_prompt }] }],
        "generationConfig": gen_cfg
    })
}

async fn gemini_flash_generate_at(
    endpoint: &str,
    api_key: &str,
    spend_guard: Option<&SpendGuard>,
    system_prompt: &str,
    user_prompt: &str,
    json_mode: bool,
    max_output_tokens: u32,
) -> Option<String> {
    if let Some(guard) = spend_guard
        && let Err(blocked) = guard.check_allowed("gemini", GEMINI_AUDIO_MODEL)
    {
        tracing::warn!(reason = %blocked, "gemini fast helper blocked by spend cap");
        return None;
    }
    let payload =
        build_gemini_text_payload(system_prompt, user_prompt, json_mode, max_output_tokens);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(TRANSCRIBE_TIMEOUT_SECS))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let resp = client
        .post(endpoint)
        .header("x-goog-api-key", api_key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| tracing::warn!(error = %e, "gemini fast helper request failed"))
        .ok()?;
    if !resp.status().is_success() {
        tracing::warn!(status = %resp.status(), "gemini fast helper returned non-2xx");
        return None;
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| tracing::warn!(error = %e, "gemini fast helper invalid JSON"))
        .ok()?;
    record_gemini_audio_spend(spend_guard, user_prompt.len(), &body);
    extract_gemini_text(&body)
}

async fn extract_via_provider(state: &AppState, user_prompt: String) -> Option<ExtractedDump> {
    let provider = state.provider.as_ref()?;
    let mut req = CompletionRequest::new(vec![
        Message::system(BRAIN_DUMP_SYSTEM_PROMPT),
        Message::user(user_prompt),
    ]);
    req.temperature = Some(0.1);
    req.max_tokens = Some(2048);
    let resp = match provider.complete(req).await {
        Ok(resp) => resp,
        Err(err) => {
            tracing::warn!(error = %err, "provider brain-dump extraction failed");
            return None;
        }
    };
    let parsed = resp.content.as_deref().and_then(parse_extracted_dump);
    if parsed.is_none() {
        tracing::warn!("provider brain-dump response did not parse into structured items");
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

    if let Some(raw) =
        gemini_flash_complete(state, BRAIN_DUMP_SYSTEM_PROMPT, &user_prompt, true, 1024).await
    {
        if let Some(parsed) = parse_extracted_dump(&raw) {
            return (parsed, "gemini");
        }
        tracing::warn!("gemini brain-dump response did not parse into structured items");
    }

    if let Some(parsed) = extract_via_provider(state, user_prompt).await {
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
    let clean = transcript.trim().to_string();
    if extract_only || looks_actionable(&clean) || (clean.len() <= 160 && !clean.contains('\n')) {
        ExtractedDump {
            tasks: vec![ExtractedTask {
                text: clean,
                due_date: None,
            }],
            ..Default::default()
        }
    } else {
        ExtractedDump {
            notes: vec![clean],
            ..Default::default()
        }
    }
}

async fn persist_tasks(
    life: &LifeService,
    tasks: &[ExtractedTask],
    prov: &WriteProvenance,
) -> Vec<String> {
    let mut created = Vec::new();
    for task in tasks {
        let text = task.text.trim();
        if text.is_empty() {
            continue;
        }
        let req = CreateTaskRequest {
            text: text.to_string(),
            due_date: task.due_date.clone().filter(|d| !d.trim().is_empty()),
            scheduled_date: None,
            priority: None,
            note_path: None,
            idempotency_key: None,
        };
        if life.create_task(&req, prov).await.is_ok() {
            created.push(text.to_string());
        }
    }
    created
}

fn persist_reminders(life: &LifeService, reminders: &[ExtractedReminder]) -> Vec<String> {
    let mut created = Vec::new();
    for rem in reminders {
        let title = rem.title.trim();
        if title.is_empty() {
            continue;
        }
        let req = CreateReminderRequest {
            title: title.to_string(),
            body: String::new(),
            due_at: rem.due_at.trim().to_string(),
            channel: None,
            target: None,
            idempotency_key: None,
        };
        if life.create_reminder(&req).is_ok() {
            created.push(title.to_string());
        }
    }
    created
}

async fn persist_notes(
    life: &LifeService,
    notes: &[String],
    prov: &WriteProvenance,
) -> Vec<String> {
    let mut appended = Vec::new();
    for note in notes {
        let line = note.trim();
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
    let tasks_created = persist_tasks(life, &extracted.tasks, prov).await;
    let reminders_created = persist_reminders(life, &extracted.reminders);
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
    {
        notes_appended = persist_notes(life, &[transcript.to_string()], prov).await;
    }

    let summary = format_dump_summary(
        tasks_created.len(),
        reminders_created.len(),
        notes_appended.len(),
        extract_only,
        source,
    );
    BrainDumpResponse {
        transcript: transcript.to_string(),
        tasks_created,
        reminders_created,
        notes_appended,
        summary,
        source: source.to_string(),
    }
}

fn format_dump_summary(
    tasks: usize,
    reminders: usize,
    notes: usize,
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
        return if extract_only {
            "No actionable tasks found in note.".into()
        } else {
            "Nothing saved.".into()
        };
    }
    if source == "fallback" {
        format!("Saved {} (offline fallback).", parts.join(", "))
    } else {
        format!("Saved {}.", parts.join(", "))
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
    async fn gemini_flash_helper_uses_json_mode_meters_spend_and_respects_cap() {
        let payload = build_gemini_text_payload("sys", "user", true, 512);
        assert_eq!(
            payload["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(
            payload["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );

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
            "candidates": [{ "content": { "parts": [{ "text": "{\"tasks\":[{\"text\":\"Buy oil filter\",\"due_date\":null}],\"reminders\":[],\"notes\":[]}" }] } }],
            "usageMetadata": { "promptTokenCount": 40_000, "candidatesTokenCount": 100 }
        }))
        .await;

        let raw = gemini_flash_generate_at(
            &endpoint,
            "test-key",
            Some(&guard),
            BRAIN_DUMP_SYSTEM_PROMPT,
            "I need to buy oil filter",
            true,
            1024,
        )
        .await
        .expect("first gemini extraction succeeds");
        let parsed = parse_extracted_dump(&raw).expect("valid JSON");
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].text, "Buy oil filter");
        assert!(guard.statuses()[0].blocked);

        // Once cap is reached, fast helper returns None without hitting upstream.
        let blocked = gemini_flash_generate_at(
            &endpoint,
            "test-key",
            Some(&guard),
            BRAIN_DUMP_SYSTEM_PROMPT,
            "another dump",
            true,
            1024,
        )
        .await;
        assert!(blocked.is_none());
    }

    #[test]
    fn parse_and_fallback_handle_prose_wrapped_json_and_actionable_dumps() {
        let wrapped = "Sure! Here are your items:\n{\"tasks\":[{\"text\":\"Verify 2009 Camry oil weight\",\"due_date\":null}],\"reminders\":[],\"notes\":[]}\nDone.";
        let parsed = parse_extracted_dump(wrapped).expect("extracts JSON from prose");
        assert_eq!(parsed.tasks.len(), 1);
        assert_eq!(parsed.tasks[0].text, "Verify 2009 Camry oil weight");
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
    }

    #[tokio::test]
    async fn brain_dump_extract_only_creates_tasks_without_duplicating_note() {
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
            r#"{"tasks":[{"text":"Verify 2009 Camry oil & filter spec","due_date":null},{"text":"Buy motor oil and filter","due_date":null}],"reminders":[],"notes":["Prefers Walmart if cheapest"]}"#,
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
                        r#"{"text":"I need to buy oil and filter for my 2009 Camry","extract_only":true}"#,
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
        assert_eq!(parsed.tasks_created.len(), 2);
        assert!(parsed.notes_appended.is_empty());
        assert_eq!(parsed.summary, "Saved 2 tasks.");

        assert_eq!(
            format_dump_summary(0, 0, 0, true, "provider"),
            "No actionable tasks found in note."
        );
        assert_eq!(
            format_dump_summary(0, 0, 0, false, "provider"),
            "Nothing saved."
        );
        assert_eq!(
            format_dump_summary(1, 2, 1, false, "fallback"),
            "Saved 1 task, 2 reminders, 1 note (offline fallback)."
        );
    }
}
