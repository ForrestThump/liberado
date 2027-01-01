//! HTTP handlers for Speech Mode TTS (`POST /api/voice/speak`) and live capabilities
//! (`GET /api/voice/status`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

use super::voice_tts::{fetch_local_voices, synthesize_with_fallback};

#[derive(Debug, Deserialize)]
pub struct SpeakRequest {
    pub text: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub speed: Option<f32>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct VoiceStatusResponse {
    pub default_voice: String,
    pub stt_providers: Vec<String>,
    pub tts_providers: Vec<String>,
    pub fast_llm_providers: Vec<String>,
    pub voices: Vec<String>,
    pub local_healthy: bool,
}

/// Synthesize spoken text into audio bytes via the configured `[voice.tts]` fallback chain.
pub async fn voice_speak(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SpeakRequest>,
) -> Response {
    match synthesize_with_fallback(&state, &req.text, req.voice.as_deref(), req.speed).await {
        Ok(out) => {
            let mut resp = (StatusCode::OK, out.bytes).into_response();
            let headers = resp.headers_mut();
            if let Ok(ct) = HeaderValue::from_str(&out.content_type) {
                headers.insert(header::CONTENT_TYPE, ct);
            }
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            if let Ok(prov) = HeaderValue::from_str(&out.provider) {
                headers.insert("x-liberado-voice-provider", prov);
            }
            if let Ok(model) = HeaderValue::from_str(&out.model) {
                headers.insert("x-liberado-voice-model", model);
            }
            resp
        }
        Err(err) => err.into_response(),
    }
}

/// Report configured Speech Mode providers and available voices to the WebUI.
pub async fn voice_status(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let voice = &state.config.topology.voice;
    let (voices, local_healthy) = fetch_local_voices(&state).await;
    let stt_providers = if voice.stt.is_empty() {
        vec!["gemini".into()]
    } else {
        voice.stt.iter().map(|p| p.name.clone()).collect()
    };
    let tts_providers = voice.tts.iter().map(|p| p.name.clone()).collect();
    let fast_llm_providers = voice.llm.iter().map(|p| p.name.clone()).collect();
    Json(VoiceStatusResponse {
        default_voice: voice.default_voice.clone(),
        stt_providers,
        tts_providers,
        fast_llm_providers,
        voices,
        local_healthy,
    })
}
