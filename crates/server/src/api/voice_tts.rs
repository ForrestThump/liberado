//! Local-first TTS provider adapters with ordered fallback chain
//! (OpenAI-compatible `/audio/speech` -> Gemini native audio wrapped in RIFF WAV).

use std::time::Duration;

use std::time::Instant;

use base64::Engine as _;
use liberado_config::{VoiceTtsKind, VoiceTtsProvider};
use liberado_provider::SpendGuard;
use serde_json::{Value, json};

use crate::state::AppState;

use super::voice::{VoiceError, gemini_api_key, record_gemini_audio_spend};
use super::voice_stt::{build_http_client, gemini_model_endpoint, join_endpoint, resolve_env_key};

const DEFAULT_GEMINI_TTS_MODEL: &str = "gemini-2.5-flash-preview-tts";
const DEFAULT_GEMINI_TTS_VOICE: &str = "Kore";
const MAX_SPEECH_CHARS: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SpeakOutcome {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub provider: String,
    pub model: String,
}

/// Wrap raw 16-bit signed little-endian PCM bytes in a standard 44-byte RIFF/WAVE header.
pub(super) fn pcm16_to_wav(pcm: &[u8], sample_rate: u32, channels: u16) -> Vec<u8> {
    let bits_per_sample: u16 = 16;
    let byte_rate =
        sample_rate.saturating_mul(u32::from(channels) * u32::from(bits_per_sample) / 8);
    let block_align = channels.saturating_mul(bits_per_sample / 8);
    let data_len = pcm.len().min(u32::MAX as usize - 36) as u32;
    let riff_size = data_len.saturating_add(36);
    let mut wav = Vec::with_capacity(44 + pcm.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits_per_sample.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm[..data_len as usize]);
    wav
}

pub(super) fn parse_pcm_sample_rate(mime: &str) -> u32 {
    for part in mime.split(';').skip(1) {
        let trimmed = part.trim();
        if let Some(val) = trimmed
            .strip_prefix("rate=")
            .or_else(|| trimmed.strip_prefix("RATE="))
            && let Ok(hz) = val.trim().parse::<u32>()
            && (8_000..=192_000).contains(&hz)
        {
            return hz;
        }
    }
    24_000
}

/// Strip Markdown syntax, fenced code blocks, and bare URLs so TTS reads natural spoken prose.
pub(super) fn sanitize_for_speech(raw: &str) -> String {
    let mut lines = Vec::new();
    let mut in_fence = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let cleaned = clean_markdown_line(trimmed);
        if !cleaned.is_empty() {
            lines.push(cleaned);
        }
    }
    let joined = lines.join(" ");
    let collapsed: String = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_speech(&collapsed, MAX_SPEECH_CHARS)
}

fn clean_markdown_line(line: &str) -> String {
    let no_heading = line.trim_start_matches('#').trim_start();
    let no_bullet = no_heading
        .strip_prefix("- ")
        .or_else(|| no_heading.strip_prefix("* "))
        .or_else(|| no_heading.strip_prefix("> "))
        .unwrap_or(no_heading);
    let no_links = strip_markdown_links(no_bullet);
    let no_urls: Vec<&str> = no_links
        .split_whitespace()
        .filter(|w| !w.starts_with("http://") && !w.starts_with("https://"))
        .collect();
    no_urls
        .join(" ")
        .replace("**", "")
        .replace("__", "")
        .replace(['`', '*'], "")
}

fn strip_markdown_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(mid) = after_open.find("](") else {
            out.push('[');
            rest = after_open;
            continue;
        };
        let label = &after_open[..mid];
        let after_mid = &after_open[mid + 2..];
        let Some(close) = after_mid.find(')') else {
            out.push('[');
            rest = after_open;
            continue;
        };
        out.push_str(label);
        rest = &after_mid[close + 1..];
    }
    out.push_str(rest);
    out
}

fn truncate_speech(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    s[..cut].trim_end().to_string()
}

fn extract_gemini_audio(body: &Value) -> Option<(Vec<u8>, String)> {
    let parts = body
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)?;
    for part in parts {
        let inline = part.get("inlineData").or_else(|| part.get("inline_data"))?;
        let data = inline.get("data").and_then(Value::as_str)?;
        let mime = inline
            .get("mimeType")
            .or_else(|| inline.get("mime_type"))
            .and_then(Value::as_str)
            .unwrap_or("audio/L16;codec=pcm;rate=24000");
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(data.trim()) {
            if mime.to_lowercase().contains("l16") || mime.to_lowercase().contains("pcm") {
                let hz = parse_pcm_sample_rate(mime);
                return Some((pcm16_to_wav(&raw, hz, 1), "audio/wav".into()));
            }
            return Some((raw, mime.to_string()));
        }
    }
    None
}

async fn run_openai_tts(
    provider: &VoiceTtsProvider,
    text: &str,
    voice: &str,
    speed: f32,
) -> Result<(Vec<u8>, String), VoiceError> {
    let base = provider
        .base_url
        .as_deref()
        .ok_or_else(|| VoiceError::Unavailable("missing TTS base_url".into()))?;
    let url = join_endpoint(base, "audio/speech");
    let payload = json!({
        "model": provider.model,
        "input": text,
        "voice": voice,
        "response_format": "wav",
        "speed": speed,
    });
    let mut req = build_http_client(provider.timeout_secs)
        .post(&url)
        .json(&payload);
    if let Some(key) = resolve_env_key(provider.api_key_env.as_deref()) {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| VoiceError::Upstream(format!("{} TTS failed: {e}", provider.name)))?;
    if !resp.status().is_success() {
        return Err(VoiceError::Upstream(format!(
            "{} TTS HTTP {}",
            provider.name,
            resp.status()
        )));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.starts_with("audio/"))
        .unwrap_or("audio/wav")
        .to_string();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| VoiceError::Upstream(format!("{} TTS read error: {e}", provider.name)))?
        .to_vec();
    if bytes.is_empty() {
        return Err(VoiceError::Upstream(format!(
            "{} TTS returned empty audio",
            provider.name
        )));
    }
    Ok((bytes, content_type))
}

async fn run_gemini_tts(
    provider: &VoiceTtsProvider,
    fallback_key: Option<&str>,
    spend_guard: Option<&SpendGuard>,
    text: &str,
    voice: &str,
) -> Result<(Vec<u8>, String), VoiceError> {
    let key = resolve_env_key(provider.api_key_env.as_deref())
        .or_else(|| fallback_key.map(str::to_string))
        .ok_or_else(|| VoiceError::Unavailable("Gemini TTS requires GEMINI_API_KEY".into()))?;
    if let Some(guard) = spend_guard {
        guard
            .check_allowed("gemini", &provider.model)
            .map_err(|b| VoiceError::SpendBlocked(b.to_string()))?;
    }
    let endpoint = gemini_model_endpoint(provider.base_url.as_deref(), &provider.model);
    let payload = json!({
        "contents": [{ "parts": [{ "text": text }] }],
        "generationConfig": {
            "responseModalities": ["AUDIO"],
            "speechConfig": {
                "voiceConfig": {
                    "prebuiltVoiceConfig": { "voiceName": voice }
                }
            }
        }
    });
    let resp = build_http_client(provider.timeout_secs)
        .post(&endpoint)
        .header("x-goog-api-key", key)
        .json(&payload)
        .send()
        .await
        .map_err(|e| VoiceError::Upstream(format!("Gemini TTS failed: {e}")))?;
    if !resp.status().is_success() {
        return Err(VoiceError::Upstream(format!(
            "Gemini TTS HTTP {}",
            resp.status()
        )));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| VoiceError::Upstream(format!("invalid Gemini TTS response: {e}")))?;
    record_gemini_audio_spend(spend_guard, text.len(), &body);
    extract_gemini_audio(&body)
        .ok_or_else(|| VoiceError::Upstream("Gemini TTS returned no audio".into()))
}

fn pick_tts_voice<'a>(
    provider: &'a VoiceTtsProvider,
    requested: Option<&'a str>,
    default_voice: &'a str,
) -> &'a str {
    if matches!(provider.kind, VoiceTtsKind::Gemini) {
        return provider
            .voice
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or(DEFAULT_GEMINI_TTS_VOICE);
    }
    requested
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .or_else(|| provider.voice.as_deref().filter(|v| !v.trim().is_empty()))
        .unwrap_or(default_voice)
}

fn effective_tts_chain(state: &AppState) -> Vec<VoiceTtsProvider> {
    if !state.config.topology.voice.tts.is_empty() {
        return state.config.topology.voice.tts.clone();
    }
    if gemini_api_key(state).is_some() {
        return vec![VoiceTtsProvider {
            name: "gemini".into(),
            kind: VoiceTtsKind::Gemini,
            base_url: None,
            model: DEFAULT_GEMINI_TTS_MODEL.into(),
            voice: Some(DEFAULT_GEMINI_TTS_VOICE.into()),
            api_key_env: Some("GEMINI_API_KEY".into()),
            timeout_secs: 25,
        }];
    }
    Vec::new()
}

pub(super) async fn synthesize_with_fallback(
    state: &AppState,
    raw_text: &str,
    requested_voice: Option<&str>,
    speed: Option<f32>,
) -> Result<SpeakOutcome, VoiceError> {
    let text = sanitize_for_speech(raw_text);
    if text.is_empty() {
        return Err(VoiceError::BadRequest("text must not be empty".into()));
    }
    let speed = speed.unwrap_or(1.0).clamp(0.5, 2.0);
    let chain = effective_tts_chain(state);
    if chain.is_empty() {
        return Err(VoiceError::Unavailable(
            "no server TTS providers configured".into(),
        ));
    }
    let fallback_gemini_key = gemini_api_key(state);
    let default_voice = state.config.topology.voice.default_voice.as_str();
    let mut last_err = VoiceError::Unavailable("all TTS providers failed".into());
    for provider in &chain {
        let started = Instant::now();
        let voice = pick_tts_voice(provider, requested_voice, default_voice);
        let attempt = match provider.kind {
            VoiceTtsKind::Openai => run_openai_tts(provider, &text, voice, speed).await,
            VoiceTtsKind::Gemini => {
                run_gemini_tts(
                    provider,
                    fallback_gemini_key.as_deref(),
                    state.spend_guard.as_deref(),
                    &text,
                    voice,
                )
                .await
            }
        };
        let latency_ms = started.elapsed().as_millis() as u64;
        match attempt {
            Ok((bytes, content_type)) => {
                tracing::info!(
                    provider = %provider.name,
                    model = %provider.model,
                    voice,
                    bytes = bytes.len(),
                    latency_ms,
                    "voice TTS completed"
                );
                return Ok(SpeakOutcome {
                    bytes,
                    content_type,
                    provider: provider.name.clone(),
                    model: provider.model.clone(),
                });
            }
            Err(err) => {
                tracing::warn!(
                    provider = %provider.name,
                    model = %provider.model,
                    latency_ms,
                    error = %err.detail(),
                    "TTS provider failed; trying next fallback"
                );
                last_err = err;
            }
        }
    }
    Err(last_err)
}

/// Best-effort fast probe for local OpenAI-compatible `/audio/voices` (800 ms cap).
pub(super) async fn fetch_local_voices(state: &AppState) -> (Vec<String>, bool) {
    let Some(first_openai) = state
        .config
        .topology
        .voice
        .tts
        .iter()
        .find(|p| matches!(p.kind, VoiceTtsKind::Openai) && p.base_url.is_some())
    else {
        return (
            default_voice_list(&state.config.topology.voice.default_voice),
            false,
        );
    };
    let Some(base) = first_openai.base_url.as_deref() else {
        return (
            default_voice_list(&state.config.topology.voice.default_voice),
            false,
        );
    };
    let url = join_endpoint(base, "audio/voices");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(800))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    if let Ok(resp) = client.get(&url).send().await
        && resp.status().is_success()
        && let Ok(val) = resp.json::<Value>().await
        && let Some(arr) = val.get("voices").and_then(Value::as_array)
    {
        let voices: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if !voices.is_empty() {
            return (voices, true);
        }
    }
    (
        default_voice_list(&state.config.topology.voice.default_voice),
        false,
    )
}

fn default_voice_list(default_voice: &str) -> Vec<String> {
    let mut out = vec![default_voice.to_string()];
    for v in ["af_heart", "af_bella", "af_nova", "am_adam", "ef_dora"] {
        if !out.iter().any(|x| x == v) {
            out.push(v.to_string());
        }
    }
    out
}
