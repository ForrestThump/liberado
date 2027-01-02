//! Local-first STT provider adapters with ordered fallback chain
//! (OpenAI-compatible `/audio/transcriptions` -> Gemini -> OpenRouter).

use std::time::{Duration, Instant};

use base64::Engine as _;
use liberado_config::{VoiceSttKind, VoiceSttProvider};
use liberado_provider::SpendGuard;
use serde_json::{Value, json};

use crate::state::AppState;

use super::voice::{
    VoiceError, extract_gemini_text, gemini_api_key, record_gemini_audio_spend,
    validate_audio_input,
};

const DEFAULT_GEMINI_STT_MODEL: &str = "gemini-3.5-flash-lite";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TranscribeOutcome {
    pub text: String,
    pub model: String,
    pub provider: String,
}

pub(super) fn resolve_env_key(env_name: Option<&str>) -> Option<String> {
    let name = env_name?.trim();
    if name.is_empty() {
        return None;
    }
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub(super) fn join_endpoint(base_url: &str, suffix: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        suffix.trim_start_matches('/')
    )
}

pub(super) fn gemini_model_endpoint(base_url: Option<&str>, model: &str) -> String {
    match base_url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(custom) if custom.contains(":generateContent") => custom.to_string(),
        Some(custom) => join_endpoint(custom, &format!("models/{model}:generateContent")),
        None => format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        ),
    }
}

pub(super) fn build_http_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs.max(1)))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

pub(super) fn mime_to_audio_ext(mime: &str) -> (&'static str, &'static str) {
    let clean = mime.split(';').next().unwrap_or("").trim().to_lowercase();
    match clean.as_str() {
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => ("audio.m4a", "mp4"),
        "audio/ogg" => ("audio.ogg", "ogg"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => ("audio.wav", "wav"),
        "audio/mpeg" | "audio/mp3" => ("audio.mp3", "mp3"),
        _ => ("audio.webm", "webm"),
    }
}

/// Build an RFC 7578 `multipart/form-data` body for OpenAI-compatible `/audio/transcriptions`.
pub(super) fn build_openai_multipart(
    boundary: &str,
    filename: &str,
    mime: &str,
    model: &str,
    audio_bytes: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(audio_bytes.len() + 512);
    let head = format!(
        "--{boundary}\r\n\
         Content-Disposition: form-data; name=\"model\"\r\n\r\n\
         {model}\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"response_format\"\r\n\r\n\
         json\r\n\
         --{boundary}\r\n\
         Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
         Content-Type: {mime}\r\n\r\n"
    );
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(audio_bytes);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

fn parse_openai_stt_text(raw: &str) -> Option<String> {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        return val
            .get("text")
            .and_then(Value::as_str)
            .map(|t| t.trim().to_string());
    }
    let trimmed = raw.trim();
    if !trimmed.is_empty() && !trimmed.starts_with('{') {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn extract_openrouter_text(body: &Value) -> Option<String> {
    body.get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

async fn run_openai_stt(
    provider: &VoiceSttProvider,
    audio_b64: &str,
    clean_mime: &str,
) -> Result<String, VoiceError> {
    let base = provider
        .base_url
        .as_deref()
        .ok_or_else(|| VoiceError::Unavailable("missing STT base_url".into()))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(audio_b64)
        .map_err(|e| VoiceError::BadRequest(format!("invalid audio_base64: {e}")))?;
    let (filename, _) = mime_to_audio_ext(clean_mime);
    let boundary = "----LiberadoVoiceBoundary7MA4YWxkTrZu0gW";
    let body = build_openai_multipart(boundary, filename, clean_mime, &provider.model, &bytes);
    let url = join_endpoint(base, "audio/transcriptions");
    let mut req = build_http_client(provider.timeout_secs)
        .post(&url)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body);
    if let Some(key) = resolve_env_key(provider.api_key_env.as_deref()) {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| VoiceError::Upstream(format!("{} STT failed: {e}", provider.name)))?;
    if !resp.status().is_success() {
        return Err(VoiceError::Upstream(format!(
            "{} STT HTTP {}",
            provider.name,
            resp.status()
        )));
    }
    let raw = resp
        .text()
        .await
        .map_err(|e| VoiceError::Upstream(format!("{} STT body error: {e}", provider.name)))?;
    parse_openai_stt_text(&raw)
        .ok_or_else(|| VoiceError::Upstream(format!("{} STT returned empty text", provider.name)))
}

async fn run_gemini_stt(
    provider: &VoiceSttProvider,
    fallback_key: Option<&str>,
    spend_guard: Option<&SpendGuard>,
    audio_b64: &str,
    clean_mime: &str,
) -> Result<String, VoiceError> {
    let key = resolve_env_key(provider.api_key_env.as_deref())
        .or_else(|| fallback_key.map(str::to_string))
        .ok_or_else(|| {
            VoiceError::Unavailable(
                "voice transcription requires GEMINI_API_KEY (or use browser dictation)".into(),
            )
        })?;
    if let Some(guard) = spend_guard {
        guard
            .check_allowed("gemini", &provider.model)
            .map_err(|b| VoiceError::SpendBlocked(b.to_string()))?;
    }
    let endpoint = gemini_model_endpoint(provider.base_url.as_deref(), &provider.model);
    let payload = json!({
        "contents": [{
            "parts": [
                { "text": "Transcribe this voice note verbatim. Return only the spoken words, no timestamps or commentary." },
                { "inline_data": { "mime_type": clean_mime, "data": audio_b64 } }
            ]
        }]
    });
    let resp = build_http_client(provider.timeout_secs)
        .post(&endpoint)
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
    record_gemini_audio_spend(spend_guard, audio_b64.len(), &body);
    extract_gemini_text(&body).ok_or_else(|| VoiceError::Upstream("empty transcription".into()))
}

async fn run_openrouter_stt(
    provider: &VoiceSttProvider,
    spend_guard: Option<&SpendGuard>,
    audio_b64: &str,
    clean_mime: &str,
) -> Result<String, VoiceError> {
    let base = provider
        .base_url
        .as_deref()
        .ok_or_else(|| VoiceError::Unavailable("missing OpenRouter STT base_url".into()))?;
    let key = resolve_env_key(provider.api_key_env.as_deref())
        .ok_or_else(|| VoiceError::Unavailable("missing OpenRouter API key".into()))?;
    if let Some(guard) = spend_guard {
        guard
            .check_allowed("openrouter", &provider.model)
            .map_err(|b| VoiceError::SpendBlocked(b.to_string()))?;
    }
    let (_, fmt) = mime_to_audio_ext(clean_mime);
    let url = join_endpoint(base, "chat/completions");
    let payload = json!({
        "model": provider.model,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "Transcribe this audio verbatim. Return only the spoken words." },
                { "type": "input_audio", "input_audio": { "data": audio_b64, "format": fmt } }
            ]
        }]
    });
    let resp = build_http_client(provider.timeout_secs)
        .post(&url)
        .bearer_auth(key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| VoiceError::Upstream(format!("{} STT failed: {e}", provider.name)))?;
    if !resp.status().is_success() {
        return Err(VoiceError::Upstream(format!(
            "{} STT HTTP {}",
            provider.name,
            resp.status()
        )));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| VoiceError::Upstream(format!("{} STT JSON error: {e}", provider.name)))?;
    extract_openrouter_text(&body)
        .ok_or_else(|| VoiceError::Upstream(format!("{} STT empty response", provider.name)))
}

fn effective_stt_chain(state: &AppState) -> Vec<VoiceSttProvider> {
    if !state.config.topology.voice.stt.is_empty() {
        return state.config.topology.voice.stt.clone();
    }
    vec![VoiceSttProvider {
        name: "gemini".into(),
        kind: VoiceSttKind::Gemini,
        base_url: None,
        model: DEFAULT_GEMINI_STT_MODEL.into(),
        api_key_env: Some("GEMINI_API_KEY".into()),
        timeout_secs: 30,
    }]
}

pub(super) async fn transcribe_with_fallback(
    state: &AppState,
    audio_b64: &str,
    mime: &str,
) -> Result<TranscribeOutcome, VoiceError> {
    let (data, clean_mime) = validate_audio_input(audio_b64, mime)?;
    let chain = effective_stt_chain(state);
    let fallback_gemini_key = gemini_api_key(state);
    let mut last_err = VoiceError::Unavailable("no STT providers configured".into());
    for provider in &chain {
        let started = Instant::now();
        let attempt = match provider.kind {
            VoiceSttKind::Openai => run_openai_stt(provider, data, clean_mime).await,
            VoiceSttKind::Gemini => {
                run_gemini_stt(
                    provider,
                    fallback_gemini_key.as_deref(),
                    state.spend_guard.as_deref(),
                    data,
                    clean_mime,
                )
                .await
            }
            VoiceSttKind::Openrouter => {
                run_openrouter_stt(provider, state.spend_guard.as_deref(), data, clean_mime).await
            }
        };
        let latency_ms = started.elapsed().as_millis() as u64;
        match attempt {
            Ok(text) => {
                tracing::info!(
                    provider = %provider.name,
                    model = %provider.model,
                    chars = text.len(),
                    latency_ms,
                    "voice STT completed"
                );
                return Ok(TranscribeOutcome {
                    text,
                    model: provider.model.clone(),
                    provider: provider.name.clone(),
                });
            }
            Err(VoiceError::BadRequest(msg)) => return Err(VoiceError::BadRequest(msg)),
            Err(err) => {
                tracing::warn!(
                    provider = %provider.name,
                    model = %provider.model,
                    latency_ms,
                    error = %err.detail(),
                    "STT provider failed; trying next fallback"
                );
                last_err = err;
            }
        }
    }
    Err(last_err)
}
