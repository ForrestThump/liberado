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
}
