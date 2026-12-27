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

const BRAIN_DUMP_SYSTEM_PROMPT: &str = "You extract structured items from a short personal brain \
dump. Return ONLY a JSON object with keys \"tasks\", \"reminders\", and \"notes\":\n\
{\n\
  \"tasks\": [{\"text\": \"string\", \"due_date\": \"YYYY-MM-DD or null\"}],\n\
  \"reminders\": [{\"title\": \"string\", \"due_at\": \"RFC3339 UTC timestamp\"}],\n\
  \"notes\": [\"string\"]\n\
}\n\
Rules:\n\
- Put time-specific nudges (e.g. 'remind me at 3pm') in reminders with an exact RFC3339 UTC due_at.\n\
- Put actionable to-dos in tasks (due_date optional YYYY-MM-DD).\n\
- Put loose thoughts, observations, or context in notes.\n\
- Never invent items the user did not mention. Return valid JSON only.";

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
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BrainDumpResponse {
    pub transcript: String,
    pub tasks_created: Vec<String>,
    pub reminders_created: Vec<String>,
    pub notes_appended: Vec<String>,
    pub summary: String,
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
    let extracted = extract_dump_items(&state, &transcript).await;
    let outcome = persist_dump(life, &extracted, &transcript, &prov).await;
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

async fn extract_dump_items(state: &AppState, transcript: &str) -> ExtractedDump {
    if let Some(provider) = state.provider.as_ref() {
        let tz = UserTimezone::parse(&state.config.topology.timezone)
            .unwrap_or_else(|_| UserTimezone::default_zone());
        let local_ctx = tz.context_line_at(UtcStamp::now());
        let mut req = CompletionRequest::new(vec![
            Message::system(BRAIN_DUMP_SYSTEM_PROMPT),
            Message::user(format!("{local_ctx}\n\nBrain dump:\n{transcript}")),
        ]);
        req.temperature = Some(0.1);
        req.max_tokens = Some(512);
        if let Ok(resp) = provider.complete(req).await
            && let Some(raw) = resp.content.as_deref()
            && let Some(parsed) = parse_extracted_dump(raw)
        {
            return parsed;
        }
    }
    fallback_dump(transcript)
}

fn parse_extracted_dump(raw: &str) -> Option<ExtractedDump> {
    let trimmed = raw.trim();
    let json_slice = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(trimmed);
    let parsed: ExtractedDump = serde_json::from_str(json_slice).ok()?;
    if parsed.tasks.is_empty() && parsed.reminders.is_empty() && parsed.notes.is_empty() {
        return None;
    }
    Some(parsed)
}

fn fallback_dump(transcript: &str) -> ExtractedDump {
    let clean = transcript.trim().to_string();
    if clean.len() <= 160 && !clean.contains('\n') {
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

async fn persist_dump(
    life: &LifeService,
    extracted: &ExtractedDump,
    transcript: &str,
    prov: &WriteProvenance,
) -> BrainDumpResponse {
    let mut tasks_created = Vec::new();
    let mut reminders_created = Vec::new();
    let mut notes_appended = Vec::new();

    for task in &extracted.tasks {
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
            tasks_created.push(text.to_string());
        }
    }

    for rem in &extracted.reminders {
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
            reminders_created.push(title.to_string());
        }
    }

    for note in &extracted.notes {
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
            notes_appended.push(line.to_string());
        }
    }

    // Never silently drop a brain dump if every extracted item failed validation (e.g. bad due_at).
    if tasks_created.is_empty() && reminders_created.is_empty() && notes_appended.is_empty() {
        let req = AppendDailyNoteRequest {
            text: format!("- {}", transcript.trim()),
            date: None,
            heading: None,
            idempotency_key: None,
        };
        if life.append_daily_note(&req, prov).await.is_ok() {
            notes_appended.push(transcript.trim().to_string());
        }
    }

    let summary = format_dump_summary(
        tasks_created.len(),
        reminders_created.len(),
        notes_appended.len(),
    );
    BrainDumpResponse {
        transcript: transcript.to_string(),
        tasks_created,
        reminders_created,
        notes_appended,
        summary,
    }
}

fn format_dump_summary(tasks: usize, reminders: usize, notes: usize) -> String {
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
        "Nothing saved.".into()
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
}
