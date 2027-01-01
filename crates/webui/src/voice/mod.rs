//! Cross-platform wrapper around browser `js/voice.js` (MediaRecorder + Web Speech API)
//! plus daemon transcription/brain-dump API calls.

#[cfg(target_arch = "wasm32")]
mod bindgen;
pub mod chunker;
pub mod speech;

use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct VoiceCapabilities {
    #[serde(default)]
    pub has_media_recorder: bool,
    #[serde(default)]
    pub has_speech_recognition: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RecordedAudio {
    pub audio_base64: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct DictationResult {
    #[serde(default)]
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscribeResponse {
    pub text: String,
    pub model: String,
    #[serde(default)]
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrainDumpResponse {
    pub transcript: String,
    #[serde(default)]
    pub tasks_created: Vec<String>,
    #[serde(default)]
    pub reminders_created: Vec<String>,
    #[serde(default)]
    pub notes_appended: Vec<String>,
    #[serde(default)]
    pub skipped_duplicates: usize,
    pub summary: String,
    #[serde(default)]
    pub source: String,
}

#[cfg(target_arch = "wasm32")]
pub(super) fn js_err(err: wasm_bindgen::JsValue) -> String {
    if let Some(s) = err.as_string() {
        return s;
    }
    js_sys::Reflect::get(&err, &wasm_bindgen::JsValue::from_str("message"))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| "Voice capture failed.".into())
}

pub fn capabilities() -> VoiceCapabilities {
    #[cfg(target_arch = "wasm32")]
    {
        bindgen::voice_capabilities_json_raw()
            .ok()
            .and_then(|v| v.as_string())
            .and_then(|s| parse_capabilities(&s).ok())
            .unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        VoiceCapabilities::default()
    }
}

pub async fn start_recording() -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    {
        bindgen::start_audio_recording_raw()
            .await
            .map(|_| ())
            .map_err(js_err)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err("Voice recording requires a browser.".into())
    }
}

pub async fn stop_recording() -> Result<RecordedAudio, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let val = bindgen::stop_audio_recording_json_raw()
            .await
            .map_err(js_err)?;
        let raw = val
            .as_string()
            .ok_or_else(|| "Voice recorder returned no data.".to_string())?;
        parse_recorded_audio(&raw)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err("Voice recording requires a browser.".into())
    }
}

pub fn cancel_recording() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = bindgen::cancel_audio_recording_raw();
    }
}

pub async fn dictate_once() -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let val = bindgen::dictate_once_json_raw().await.map_err(js_err)?;
        let raw = val
            .as_string()
            .ok_or_else(|| "Dictation returned no text.".to_string())?;
        parse_dictation(&raw)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Err("Dictation requires a browser.".into())
    }
}

/// Upload recorded audio to `POST /api/voice/transcribe` and return spoken text.
pub async fn transcribe_audio(api_base: &str, audio: &RecordedAudio) -> Result<String, String> {
    let url = format!("{api_base}/api/voice/transcribe");
    let resp = crate::http::post_json(
        &url,
        &json!({
            "audio_base64": audio.audio_base64,
            "mime_type": audio.mime_type,
        }),
    )
    .await
    .map_err(|e| format!("Could not reach transcription endpoint: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let detail = resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(detail);
    }
    let parsed: TranscribeResponse = resp
        .json()
        .await
        .map_err(|e| format!("Invalid transcription response: {e}"))?;
    Ok(parsed.text)
}

/// Upload recorded audio to `POST /api/voice/brain-dump` to transcribe and file tasks/reminders/notes.
pub async fn brain_dump_audio(
    api_base: &str,
    audio: &RecordedAudio,
) -> Result<BrainDumpResponse, String> {
    post_brain_dump(
        api_base,
        &json!({
            "audio_base64": audio.audio_base64,
            "mime_type": audio.mime_type,
        }),
    )
    .await
}

/// Send plain text (typed or dictated) to `POST /api/voice/brain-dump` to file tasks/reminders/notes.
pub async fn brain_dump_text(api_base: &str, text: &str) -> Result<BrainDumpResponse, String> {
    post_brain_dump(api_base, &json!({ "text": text.trim() })).await
}

/// Extract actionable tasks and reminders from today's full daily note on the server
/// without duplicating note text.
pub async fn extract_tasks_from_daily_note(api_base: &str) -> Result<BrainDumpResponse, String> {
    post_brain_dump(
        api_base,
        &json!({ "from_daily_note": true, "extract_only": true }),
    )
    .await
}

async fn post_brain_dump(
    api_base: &str,
    body: &serde_json::Value,
) -> Result<BrainDumpResponse, String> {
    let url = format!("{api_base}/api/voice/brain-dump");
    let resp = crate::http::post_json(&url, body)
        .await
        .map_err(|e| format!("Could not reach brain-dump endpoint: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let detail = resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(detail);
    }
    resp.json::<BrainDumpResponse>()
        .await
        .map_err(|e| format!("Invalid brain-dump response: {e}"))
}

pub fn append_spoken_text(existing: &str, spoken: &str) -> String {
    let spoken = spoken.trim();
    if spoken.is_empty() {
        return existing.to_string();
    }
    if existing.trim().is_empty() {
        spoken.to_string()
    } else if existing.ends_with(char::is_whitespace) {
        format!("{existing}{spoken}")
    } else {
        format!("{existing} {spoken}")
    }
}

fn parse_capabilities(raw: &str) -> Result<VoiceCapabilities, String> {
    serde_json::from_str(raw).map_err(|e| format!("Bad voice capability payload: {e}"))
}

fn parse_recorded_audio(raw: &str) -> Result<RecordedAudio, String> {
    serde_json::from_str(raw).map_err(|e| format!("Bad recorded audio payload: {e}"))
}

fn parse_dictation(raw: &str) -> Result<String, String> {
    let parsed: DictationResult =
        serde_json::from_str(raw).map_err(|e| format!("Bad dictation payload: {e}"))?;
    Ok(parsed.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_voice_payloads_and_appends_spoken_text_cleanly() {
        let caps =
            parse_capabilities(r#"{"has_media_recorder":true,"has_speech_recognition":false}"#)
                .unwrap();
        assert!(caps.has_media_recorder);
        assert!(!caps.has_speech_recognition);

        let audio =
            parse_recorded_audio(r#"{"audio_base64":"AAAA","mime_type":"audio/webm"}"#).unwrap();
        assert_eq!(audio.mime_type, "audio/webm");

        assert_eq!(
            parse_dictation(r#"{"text":"call dentist"}"#).unwrap(),
            "call dentist"
        );
        assert_eq!(append_spoken_text("", "buy milk"), "buy milk");
        assert_eq!(append_spoken_text("hello", "world"), "hello world");
        assert_eq!(append_spoken_text("hello ", "world"), "hello world");
        assert_eq!(append_spoken_text("hello", "  "), "hello");
    }
}
