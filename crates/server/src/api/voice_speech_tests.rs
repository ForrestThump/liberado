//! Unit and mock-HTTP integration tests for local-first Speech Mode STT, TTS, status, and fast-turn.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use liberado_config::{
    VoiceConfig, VoiceLlmProvider, VoiceSttKind, VoiceSttProvider, VoiceTtsKind, VoiceTtsProvider,
};
use liberado_provider::{CompletionResponse, MockProvider};
use serde_json::json;
use tokio::net::TcpListener;
use tower::ServiceExt;

use crate::state::AppState;

use super::voice::{TranscribeResponse, voice_transcribe};
use super::voice_fast_chat::{ThinkFilter, extract_sse_delta, voice_fast_turn};
use super::voice_speech::{VoiceStatusResponse, voice_speak, voice_status};
use super::voice_stt::{build_openai_multipart, join_endpoint, mime_to_audio_ext};
use super::voice_tts::{parse_pcm_sample_rate, pcm16_to_wav, sanitize_for_speech};

async fn spawn_mock_server(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

#[test]
fn pure_voice_helpers_format_multipart_wav_and_clean_speech() {
    assert_eq!(
        join_endpoint("http://host:8400/v1/", "/audio/speech"),
        "http://host:8400/v1/audio/speech"
    );
    assert_eq!(
        mime_to_audio_ext("audio/mp4;codecs=mp4a"),
        ("audio.m4a", "mp4")
    );
    assert_eq!(mime_to_audio_ext("audio/ogg"), ("audio.ogg", "ogg"));
    assert_eq!(mime_to_audio_ext("audio/wav"), ("audio.wav", "wav"));
    assert_eq!(mime_to_audio_ext("audio/mpeg"), ("audio.mp3", "mp3"));
    assert_eq!(
        mime_to_audio_ext("audio/webm;codecs=opus"),
        ("audio.webm", "webm")
    );

    let mp = build_openai_multipart("BOUND", "audio.webm", "audio/webm", "parakeet", b"ABC");
    let mp_str = String::from_utf8_lossy(&mp);
    assert!(mp_str.contains("name=\"model\"\r\n\r\nparakeet"));
    assert!(mp_str.contains("filename=\"audio.webm\""));
    assert!(mp_str.contains("ABC\r\n--BOUND--"));

    let wav = pcm16_to_wav(&[1, 2, 3, 4], 24_000, 1);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[36..40], b"data");
    assert_eq!(wav.len(), 48);
    assert_eq!(
        parse_pcm_sample_rate("audio/L16;codec=pcm;rate=24000"),
        24_000
    );
    assert_eq!(parse_pcm_sample_rate("audio/L16;rate=16000"), 16_000);
    assert_eq!(parse_pcm_sample_rate("audio/L16"), 24_000);

    let cleaned = sanitize_for_speech(
        "## Summary\n- Check [docs](https://example.com) and **bold** `code` https://raw.url\n```rust\nfn x(){}\n```\nDone.",
    );
    assert_eq!(cleaned, "Summary Check docs and bold code Done.");
}

#[test]
fn think_filter_and_sse_delta_strip_reasoning_spans() {
    let mut f = ThinkFilter::default();
    let mut out = String::new();
    out.push_str(&f.push("Hi "));
    out.push_str(&f.push("<thi"));
    out.push_str(&f.push("nk>secret thoughts</thi"));
    out.push_str(&f.push("nk>there!"));
    out.push_str(&f.finish());
    assert_eq!(out, "Hi there!");

    let mut unclosed = ThinkFilter::default();
    assert_eq!(unclosed.push("<think>never ends"), "");
    assert_eq!(unclosed.finish(), "");

    assert_eq!(
        extract_sse_delta(r#"data: {"choices":[{"delta":{"content":"hello"}}]}"#),
        Some("hello".into())
    );
    assert_eq!(extract_sse_delta("data: [DONE]"), None);
    assert_eq!(extract_sse_delta(": heartbeat"), None);
}

#[tokio::test]
async fn stt_and_tts_fall_back_from_failing_primary_to_healthy_secondary() {
    let failing = spawn_mock_server(
        Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|| async { StatusCode::BAD_GATEWAY }),
            )
            .route(
                "/v1/audio/speech",
                post(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            ),
    )
    .await;
    let healthy = spawn_mock_server(
        Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|| async { Json(json!({ "text": "hello from backup stt" })) }),
            )
            .route(
                "/v1/audio/speech",
                post(|| async {
                    (
                        StatusCode::OK,
                        [("content-type", "audio/wav")],
                        b"RIFF1234".to_vec(),
                    )
                }),
            )
            .route(
                "/v1/audio/voices",
                get(|| async { Json(json!({ "voices": ["af_heart", "am_adam"] })) }),
            ),
    )
    .await;

    let mut cfg = liberado_bootstrap::Config::default();
    cfg.topology.voice = VoiceConfig {
        default_voice: "af_heart".into(),
        stt: vec![
            VoiceSttProvider {
                name: "primary-down".into(),
                kind: VoiceSttKind::Openai,
                base_url: Some(format!("{failing}/v1")),
                model: "parakeet".into(),
                api_key_env: None,
                timeout_secs: 5,
            },
            VoiceSttProvider {
                name: "secondary-ok".into(),
                kind: VoiceSttKind::Openai,
                base_url: Some(format!("{healthy}/v1")),
                model: "whisper-1".into(),
                api_key_env: None,
                timeout_secs: 5,
            },
        ],
        tts: vec![
            VoiceTtsProvider {
                name: "primary-down".into(),
                kind: VoiceTtsKind::Openai,
                base_url: Some(format!("{failing}/v1")),
                model: "kokoro-v1".into(),
                voice: Some("af_heart".into()),
                api_key_env: None,
                timeout_secs: 5,
            },
            VoiceTtsProvider {
                name: "secondary-ok".into(),
                kind: VoiceTtsKind::Openai,
                base_url: Some(format!("{healthy}/v1")),
                model: "tts-1".into(),
                voice: Some("af_heart".into()),
                api_key_env: None,
                timeout_secs: 5,
            },
        ],
        ..Default::default()
    };

    let state = Arc::new(AppState::inert_for_test(cfg));
    let app = Router::new()
        .route("/api/voice/transcribe", post(voice_transcribe))
        .route("/api/voice/speak", post(voice_speak))
        .route("/api/voice/status", get(voice_status))
        .with_state(state);

    let b64 = base64::engine::general_purpose::STANDARD.encode(b"fake-audio-bytes");
    let stt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/transcribe")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "audio_base64": b64, "mime_type": "audio/webm" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stt_resp.status(), StatusCode::OK);
    let stt_body: TranscribeResponse = serde_json::from_slice(
        &axum::body::to_bytes(stt_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stt_body.text, "hello from backup stt");
    assert_eq!(stt_body.provider, "secondary-ok");

    let tts_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/speak")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "text": "Hello **world**!" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tts_resp.status(), StatusCode::OK);
    assert_eq!(
        tts_resp.headers().get("x-liberado-voice-provider").unwrap(),
        "secondary-ok"
    );
    let wav = axum::body::to_bytes(tts_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    assert_eq!(&wav[..], b"RIFF1234");

    let status_resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/voice/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status: VoiceStatusResponse = serde_json::from_slice(
        &axum::body::to_bytes(status_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status.default_voice, "af_heart");
    assert_eq!(status.stt_providers, vec!["primary-down", "secondary-ok"]);
    assert_eq!(status.tts_providers, vec!["primary-down", "secondary-ok"]);
}

#[tokio::test]
async fn fast_turn_streams_local_llm_and_falls_back_to_daemon_provider() {
    let llm_server = spawn_mock_server(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"<think>plan</think>Hello \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"friend.\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            (StatusCode::OK, [("content-type", "text/event-stream")], sse)
        }),
    ))
    .await;

    let mut cfg = liberado_bootstrap::Config::default();
    cfg.topology.voice.llm = vec![VoiceLlmProvider {
        name: "local-gpu".into(),
        base_url: format!("{llm_server}/v1"),
        model: "qwen3.5:9b".into(),
        api_key_env: None,
        timeout_secs: 10,
    }];
    let state = Arc::new(AppState::inert_for_test(cfg));
    let app = Router::new()
        .route("/api/voice/fast-turn", post(voice_fast_turn))
        .with_state(state);

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/fast-turn")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "message": "Hi there" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = String::from_utf8(
        axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("event: session"));
    assert!(body.contains("Hello "));
    assert!(body.contains("friend."));
    assert!(!body.contains("plan"));
    assert!(body.contains("event: session_finished"));

    // Daemon provider fallback when [voice.llm] is empty
    let mock = Arc::new(MockProvider::new("mock-voice"));
    mock.push(CompletionResponse::text("Fallback spoken answer."));
    let mut state2 = AppState::inert_for_test(Default::default());
    state2.provider = Some(mock);
    let app2 = Router::new()
        .route("/api/voice/fast-turn", post(voice_fast_turn))
        .with_state(Arc::new(state2));
    let resp2 = app2
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/fast-turn")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "message": "Ping", "incognito": true }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = String::from_utf8(
        axum::body::to_bytes(resp2.into_body(), 1024 * 64)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(body2.contains("Fallback spoken answer."));

    // Empty message returns 400
    let bad = Router::new()
        .route("/api/voice/fast-turn", post(voice_fast_turn))
        .with_state(Arc::new(AppState::inert_for_test(Default::default())))
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/fast-turn")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "message": "   " }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn gemini_and_openrouter_adapters_and_error_paths_work() {
    let pcm_b64 = base64::engine::general_purpose::STANDARD.encode([0u8, 1, 2, 3, 4, 5, 6, 7]);
    let pcm_b64_clone = pcm_b64.clone();
    let mock_srv = spawn_mock_server(
        Router::new()
            .route(
                "/models/gemini-3.5-flash-lite:generateContent",
                post(|| async {
                    Json(json!({
                        "candidates": [{"content": {"parts": [{"text": "gemini transcript"}]}}],
                        "usageMetadata": {"promptTokenCount": 42, "candidatesTokenCount": 4}
                    }))
                }),
            )
            .route(
                "/models/gemini-2.5-flash-preview-tts:generateContent",
                post(move || {
                    let b64 = pcm_b64_clone.clone();
                    async move {
                        Json(json!({
                            "candidates": [{
                                "content": {
                                    "parts": [{
                                        "inlineData": {
                                            "mimeType": "audio/L16;codec=pcm;rate=24000",
                                            "data": b64
                                        }
                                    }]
                                }
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    Json(json!({
                        "choices": [{"message": {"content": "openrouter transcript"}}]
                    }))
                }),
            )
            .route(
                "/v1/audio/voices",
                get(|| async { Json(json!({ "voices": ["af_heart", "ef_dora"] })) }),
            ),
    )
    .await;

    // Gemini STT + Gemini TTS (PCM -> WAV) using a non-empty env var (`PATH` is always set)
    let mut cfg = liberado_bootstrap::Config::default();
    cfg.topology.voice = VoiceConfig {
        default_voice: "af_heart".into(),
        stt: vec![VoiceSttProvider {
            name: "gemini-mock".into(),
            kind: VoiceSttKind::Gemini,
            base_url: Some(mock_srv.clone()),
            model: "gemini-3.5-flash-lite".into(),
            api_key_env: Some("PATH".into()),
            timeout_secs: 5,
        }],
        tts: vec![VoiceTtsProvider {
            name: "gemini-tts".into(),
            kind: VoiceTtsKind::Gemini,
            base_url: Some(mock_srv.clone()),
            model: "gemini-2.5-flash-preview-tts".into(),
            voice: Some("Kore".into()),
            api_key_env: Some("PATH".into()),
            timeout_secs: 5,
        }],
        ..Default::default()
    };
    let app = Router::new()
        .route("/api/voice/transcribe", post(voice_transcribe))
        .route("/api/voice/speak", post(voice_speak))
        .with_state(Arc::new(AppState::inert_for_test(cfg)));

    let b64 = base64::engine::general_purpose::STANDARD.encode(b"audio");
    let stt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/transcribe")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "audio_base64": b64, "mime_type": "audio/webm" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stt_resp.status(), StatusCode::OK);
    let parsed: TranscribeResponse = serde_json::from_slice(
        &axum::body::to_bytes(stt_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(parsed.text, "gemini transcript");
    assert_eq!(parsed.provider, "gemini-mock");

    let tts_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/speak")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "text": "Hello Gemini" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tts_resp.status(), StatusCode::OK);
    let wav = axum::body::to_bytes(tts_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");

    // Empty speak text -> 400
    let bad_tts = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/speak")
                .header("content-type", "application/json")
                .body(Body::from(json!({ "text": "```code only```" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_tts.status(), StatusCode::BAD_REQUEST);

    // OpenRouter STT + healthy local voice probe
    let mut cfg2 = liberado_bootstrap::Config::default();
    cfg2.topology.voice = VoiceConfig {
        default_voice: "af_heart".into(),
        stt: vec![VoiceSttProvider {
            name: "openrouter-mock".into(),
            kind: VoiceSttKind::Openrouter,
            base_url: Some(format!("{mock_srv}/v1")),
            model: "google/gemini-2.5-flash".into(),
            api_key_env: Some("PATH".into()),
            timeout_secs: 5,
        }],
        tts: vec![VoiceTtsProvider {
            name: "local-mock".into(),
            kind: VoiceTtsKind::Openai,
            base_url: Some(format!("{mock_srv}/v1")),
            model: "kokoro-v1".into(),
            voice: Some("af_heart".into()),
            api_key_env: None,
            timeout_secs: 5,
        }],
        ..Default::default()
    };
    let app2 = Router::new()
        .route("/api/voice/transcribe", post(voice_transcribe))
        .route("/api/voice/status", get(voice_status))
        .with_state(Arc::new(AppState::inert_for_test(cfg2)));

    let or_resp = app2
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/transcribe")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "audio_base64": b64, "mime_type": "audio/webm" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(or_resp.status(), StatusCode::OK);
    let or_parsed: TranscribeResponse = serde_json::from_slice(
        &axum::body::to_bytes(or_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(or_parsed.text, "openrouter transcript");

    let st_resp = app2
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/voice/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st: VoiceStatusResponse = serde_json::from_slice(
        &axum::body::to_bytes(st_resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(st.local_healthy);
    assert_eq!(st.voices, vec!["af_heart", "ef_dora"]);
}

#[tokio::test]
async fn empty_primary_stt_transcript_is_treated_as_silence_without_fallback() {
    let silent_primary = spawn_mock_server(Router::new().route(
        "/v1/audio/transcriptions",
        post(|| async { Json(json!({ "text": "   " })) }),
    ))
    .await;
    let secondary_should_not_run = spawn_mock_server(Router::new().route(
        "/v1/audio/transcriptions",
        post(|| async { Json(json!({ "text": "should not fall back" })) }),
    ))
    .await;

    let mut cfg = liberado_bootstrap::Config::default();
    cfg.topology.voice = VoiceConfig {
        stt: vec![
            VoiceSttProvider {
                name: "local-gpu".into(),
                kind: VoiceSttKind::Openai,
                base_url: Some(format!("{silent_primary}/v1")),
                model: "parakeet-tdt-0.6b-v3".into(),
                api_key_env: None,
                timeout_secs: 5,
            },
            VoiceSttProvider {
                name: "backup-stt".into(),
                kind: VoiceSttKind::Openai,
                base_url: Some(format!("{secondary_should_not_run}/v1")),
                model: "whisper-1".into(),
                api_key_env: None,
                timeout_secs: 5,
            },
        ],
        ..Default::default()
    };

    let app = Router::new()
        .route("/api/voice/transcribe", post(voice_transcribe))
        .with_state(Arc::new(AppState::inert_for_test(cfg)));
    let b64 = base64::engine::general_purpose::STANDARD.encode(b"quiet-room-bytes");
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/voice/transcribe")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "audio_base64": b64, "mime_type": "audio/webm" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let parsed: TranscribeResponse = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(parsed.provider, "local-gpu");
    assert_eq!(parsed.text, "");
}
