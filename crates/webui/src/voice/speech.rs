//! Speech Mode API clients and browser VAD / playback / POST-SSE wrappers.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{RecordedAudio, TranscribeResponse};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceStatus {
    #[serde(default)]
    pub default_voice: String,
    #[serde(default)]
    pub stt_providers: Vec<String>,
    #[serde(default)]
    pub tts_providers: Vec<String>,
    #[serde(default)]
    pub fast_llm_providers: Vec<String>,
    #[serde(default)]
    pub voices: Vec<String>,
    #[serde(default)]
    pub local_healthy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VadCapture {
    Audio(RecordedAudio),
    Empty,
    Cancelled,
}

#[derive(Debug, Deserialize)]
struct VadCaptureWire {
    #[serde(default)]
    audio_base64: String,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    cancelled: bool,
    #[serde(default)]
    empty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedAudio {
    pub audio_base64: String,
    pub mime_type: String,
    pub provider: String,
    pub model: String,
}

pub fn unlock_speech_audio() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = super::bindgen::unlock_speech_audio_raw();
    }
}

pub fn abort_vad_capture() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = super::bindgen::abort_vad_capture_raw();
    }
}

pub fn finish_vad_capture_now() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = super::bindgen::finish_vad_capture_now_raw();
    }
}

pub fn release_hands_free_mic() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = super::bindgen::release_hands_free_mic_raw();
    }
}

pub fn stop_playback() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = super::bindgen::stop_voice_playback_raw();
    }
}

pub fn abort_voice_stream() {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = super::bindgen::abort_voice_stream_raw();
    }
}

#[cfg(target_arch = "wasm32")]
pub async fn capture_vad_utterance<F>(
    silence_ms: u32,
    max_ms: u32,
    mut on_level: F,
) -> Result<VadCapture, String>
where
    F: FnMut(f64) + 'static,
{
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    let cb = Closure::wrap(Box::new(move |lvl: f64| on_level(lvl)) as Box<dyn FnMut(f64)>);
    let res = super::bindgen::capture_vad_utterance_json_raw(
        silence_ms,
        max_ms,
        cb.as_ref().unchecked_ref(),
    )
    .await;
    drop(cb);
    let val = res.map_err(super::js_err)?;
    let raw = val
        .as_string()
        .ok_or_else(|| "VAD capture returned no data.".to_string())?;
    parse_vad_capture(&raw)
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn capture_vad_utterance<F>(
    _silence_ms: u32,
    _max_ms: u32,
    _on_level: F,
) -> Result<VadCapture, String>
where
    F: FnMut(f64) + 'static,
{
    Err("Voice capture requires a browser.".into())
}

pub async fn play_audio(audio: &SynthesizedAudio) -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let val = super::bindgen::play_audio_base64_raw(&audio.audio_base64, &audio.mime_type)
            .await
            .map_err(super::js_err)?;
        Ok(val.as_string().unwrap_or_else(|| "ended".into()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = audio;
        Err("Audio playback requires a browser.".into())
    }
}

pub async fn speak_browser(text: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        super::bindgen::speak_browser_tts_raw(text)
            .await
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_else(|| "ended".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = text;
        "unsupported".into()
    }
}

#[cfg(target_arch = "wasm32")]
pub async fn post_sse_stream<F>(url: &str, body_json: &str, mut on_event: F) -> Result<(), String>
where
    F: FnMut(String, String) + 'static,
{
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    let csrf = crate::http::csrf_token_from_cookie().unwrap_or_default();
    let cb = Closure::wrap(Box::new(move |ev: String, data: String| on_event(ev, data))
        as Box<dyn FnMut(String, String)>);
    let res = super::bindgen::post_sse_stream_raw(
        url,
        body_json,
        crate::http::CSRF_HEADER,
        &csrf,
        cb.as_ref().unchecked_ref(),
    )
    .await;
    drop(cb);
    res.map(|_| ()).map_err(super::js_err)
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn post_sse_stream<F>(_url: &str, _body_json: &str, _on_event: F) -> Result<(), String>
where
    F: FnMut(String, String) + 'static,
{
    Err("SSE streaming requires a browser.".into())
}

pub async fn fetch_voice_status(api_base: &str) -> Result<VoiceStatus, String> {
    let url = format!("{api_base}/api/voice/status");
    let resp = crate::http::get(&url)
        .await
        .map_err(|e| format!("Could not reach voice status: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Voice status HTTP {}", resp.status()));
    }
    resp.json::<VoiceStatus>()
        .await
        .map_err(|e| format!("Invalid voice status payload: {e}"))
}

pub async fn transcribe_audio_detail(
    api_base: &str,
    audio: &RecordedAudio,
) -> Result<TranscribeResponse, String> {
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
    resp.json::<TranscribeResponse>()
        .await
        .map_err(|e| format!("Invalid transcription response: {e}"))
}

pub async fn synthesize_speech(
    api_base: &str,
    text: &str,
    voice: Option<&str>,
) -> Result<SynthesizedAudio, String> {
    let url = format!("{api_base}/api/voice/speak");
    let mut body = json!({ "text": text });
    if let Some(v) = voice.filter(|s| !s.trim().is_empty()) {
        body["voice"] = json!(v);
    }
    let resp = crate::http::post_json(&url, &body)
        .await
        .map_err(|e| format!("Could not reach TTS endpoint: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("TTS HTTP {}", resp.status()));
    }
    let mime_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("audio/wav")
        .to_string();
    let provider = resp
        .headers()
        .get("x-liberado-voice-provider")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let model = resp
        .headers()
        .get("x-liberado-voice-model")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("Could not read TTS audio: {e}"))?;
    if bytes.is_empty() {
        return Err("TTS returned empty audio.".into());
    }
    Ok(SynthesizedAudio {
        audio_base64: encode_base64(&bytes),
        mime_type,
        provider,
        model,
    })
}

pub fn parse_vad_capture(raw: &str) -> Result<VadCapture, String> {
    let wire: VadCaptureWire =
        serde_json::from_str(raw).map_err(|e| format!("Bad VAD payload: {e}"))?;
    if wire.cancelled {
        return Ok(VadCapture::Cancelled);
    }
    if wire.empty || wire.audio_base64.trim().is_empty() {
        return Ok(VadCapture::Empty);
    }
    Ok(VadCapture::Audio(RecordedAudio {
        audio_base64: wire.audio_base64,
        mime_type: if wire.mime_type.is_empty() {
            "audio/webm".into()
        } else {
            wire.mime_type
        },
    }))
}

pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64_and_parses_vad_capture_variants() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");

        assert_eq!(
            parse_vad_capture(r#"{"cancelled":true}"#).unwrap(),
            VadCapture::Cancelled
        );
        assert_eq!(
            parse_vad_capture(r#"{"empty":true}"#).unwrap(),
            VadCapture::Empty
        );
        assert_eq!(
            parse_vad_capture(r#"{"audio_base64":"AAAA","mime_type":"audio/webm"}"#).unwrap(),
            VadCapture::Audio(RecordedAudio {
                audio_base64: "AAAA".into(),
                mime_type: "audio/webm".into(),
            })
        );
    }
}
