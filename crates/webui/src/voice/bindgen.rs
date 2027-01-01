//! wasm-bindgen imports from the crate-root `js/voice.js` module (`catch` on every import).

use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/voice.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = voiceCapabilitiesJson)]
    pub fn voice_capabilities_json_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = startAudioRecording)]
    pub async fn start_audio_recording_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = stopAudioRecordingJson)]
    pub async fn stop_audio_recording_json_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = cancelAudioRecording)]
    pub fn cancel_audio_recording_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = dictateOnceJson)]
    pub async fn dictate_once_json_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = unlockSpeechAudio)]
    pub fn unlock_speech_audio_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = captureVadUtteranceJson)]
    pub async fn capture_vad_utterance_json_raw(
        silence_ms: u32,
        max_ms: u32,
        on_level: &js_sys::Function,
    ) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = abortVadCapture)]
    pub fn abort_vad_capture_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = finishVadCaptureNow)]
    pub fn finish_vad_capture_now_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = releaseHandsFreeMic)]
    pub fn release_hands_free_mic_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = playAudioBase64)]
    pub async fn play_audio_base64_raw(b64: &str, mime: &str) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = speakBrowserTts)]
    pub async fn speak_browser_tts_raw(text: &str) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = stopVoicePlayback)]
    pub fn stop_voice_playback_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = abortVoiceStream)]
    pub fn abort_voice_stream_raw() -> Result<JsValue, JsValue>;

    #[wasm_bindgen(catch, js_name = postSseStream)]
    pub async fn post_sse_stream_raw(
        url: &str,
        body_json: &str,
        csrf_header: &str,
        csrf_token: &str,
        on_event: &js_sys::Function,
    ) -> Result<JsValue, JsValue>;
}
