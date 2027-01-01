//! Pure state types, request builders, and SSE event parser for WebUI Speech Mode.

use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoicePhase {
    Idle,
    Listening,
    Recording,
    Transcribing,
    Thinking,
    Speaking,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnTaking {
    HandsFree,
    TapToTalk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrainMode {
    Agent,
    Fast,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceTurnEvent {
    Session(String),
    Meta { provider: String, model: String },
    Token(String),
    ToolStarted(String),
    ToolFinished(String),
    Finished,
    Failed(String),
    Ignore,
}

pub fn phase_label(phase: VoicePhase, turn_taking: TurnTaking) -> &'static str {
    match phase {
        VoicePhase::Idle => match turn_taking {
            TurnTaking::HandsFree => "Paused — tap orb to resume",
            TurnTaking::TapToTalk => "Tap orb to talk",
        },
        VoicePhase::Listening => "Listening… speak naturally (tap to send now)",
        VoicePhase::Recording => "Recording… tap orb to send",
        VoicePhase::Transcribing => "Transcribing…",
        VoicePhase::Thinking => "Thinking… tap to interrupt",
        VoicePhase::Speaking => "Speaking… tap orb to interrupt",
        VoicePhase::Error => "Tap orb to try again",
    }
}

pub fn orb_class(phase: VoicePhase) -> &'static str {
    match phase {
        VoicePhase::Idle => "voice-orb idle",
        VoicePhase::Listening => "voice-orb listening",
        VoicePhase::Recording => "voice-orb recording",
        VoicePhase::Transcribing => "voice-orb thinking",
        VoicePhase::Thinking => "voice-orb thinking",
        VoicePhase::Speaking => "voice-orb speaking",
        VoicePhase::Error => "voice-orb error",
    }
}

pub fn build_turn_request(
    api_base: &str,
    mode: BrainMode,
    message: &str,
    session: Option<&str>,
    incognito: bool,
    profile: Option<&str>,
    model: Option<&str>,
) -> (String, String) {
    match mode {
        BrainMode::Fast => {
            let mut body = json!({
                "message": message,
                "incognito": incognito,
            });
            if let Some(id) = session.filter(|s| !s.is_empty()) {
                body["session"] = json!(id);
            }
            (format!("{api_base}/api/voice/fast-turn"), body.to_string())
        }
        BrainMode::Agent => {
            let mut body = json!({
                "message": message,
                "incognito": incognito,
            });
            if let Some(id) = session.filter(|s| !s.is_empty()) {
                body["session"] = json!(id);
            } else if let Some(p) = profile.filter(|s| !s.is_empty()) {
                body["profile"] = json!(p);
            }
            if let Some(m) = model.filter(|s| !s.is_empty()) {
                body["model"] = json!(m);
            }
            (format!("{api_base}/api/chat/stream"), body.to_string())
        }
    }
}

pub fn parse_turn_event(event_name: &str, payload: &str) -> VoiceTurnEvent {
    let val: Value = match serde_json::from_str(payload) {
        Ok(v) => v,
        Err(_) => return VoiceTurnEvent::Ignore,
    };
    match event_name {
        "session" => val
            .get("id")
            .and_then(Value::as_str)
            .map(|s| VoiceTurnEvent::Session(s.to_string()))
            .unwrap_or(VoiceTurnEvent::Ignore),
        "meta" => {
            let provider = val
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let model = val
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            VoiceTurnEvent::Meta { provider, model }
        }
        "token" => val
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| VoiceTurnEvent::Token(s.to_string()))
            .unwrap_or(VoiceTurnEvent::Ignore),
        "tool_started" => val
            .get("name")
            .and_then(Value::as_str)
            .map(|s| VoiceTurnEvent::ToolStarted(s.to_string()))
            .unwrap_or(VoiceTurnEvent::Ignore),
        "tool_finished" => val
            .get("name")
            .and_then(Value::as_str)
            .map(|s| VoiceTurnEvent::ToolFinished(s.to_string()))
            .unwrap_or(VoiceTurnEvent::Ignore),
        "session_finished" | "done" => VoiceTurnEvent::Finished,
        "failed" | "error" => VoiceTurnEvent::Failed(
            val.get("message")
                .or_else(|| val.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("Voice turn failed.")
                .to_string(),
        ),
        _ => VoiceTurnEvent::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_agent_and_fast_turn_requests_and_parses_sse_events() {
        let (url_fast, body_fast) = build_turn_request(
            "https://lib.local",
            BrainMode::Fast,
            "Hello",
            Some("01ABC"),
            false,
            Some("work"),
            Some("m1"),
        );
        assert_eq!(url_fast, "https://lib.local/api/voice/fast-turn");
        assert!(body_fast.contains("\"session\":\"01ABC\""));
        assert!(!body_fast.contains("\"profile\""));

        let (url_agent, body_agent) = build_turn_request(
            "https://lib.local",
            BrainMode::Agent,
            "Check tasks",
            None,
            false,
            Some("default"),
            Some("qwen3.5:9b"),
        );
        assert_eq!(url_agent, "https://lib.local/api/chat/stream");
        assert!(body_agent.contains("\"profile\":\"default\""));
        assert!(body_agent.contains("\"model\":\"qwen3.5:9b\""));

        assert_eq!(
            parse_turn_event("session", r#"{"id":"01XYZ"}"#),
            VoiceTurnEvent::Session("01XYZ".into())
        );
        assert_eq!(
            parse_turn_event("meta", r#"{"provider":"local-gpu","model":"qwen3.5:9b"}"#),
            VoiceTurnEvent::Meta {
                provider: "local-gpu".into(),
                model: "qwen3.5:9b".into()
            }
        );
        assert_eq!(
            parse_turn_event("token", r#"{"text":"Hi"}"#),
            VoiceTurnEvent::Token("Hi".into())
        );
        assert_eq!(
            parse_turn_event("tool_started", r#"{"name":"weather"}"#),
            VoiceTurnEvent::ToolStarted("weather".into())
        );
        assert_eq!(
            parse_turn_event("tool_finished", r#"{"name":"weather"}"#),
            VoiceTurnEvent::ToolFinished("weather".into())
        );
        assert_eq!(
            parse_turn_event("session_finished", r#"{"status":"completed"}"#),
            VoiceTurnEvent::Finished
        );
        assert_eq!(
            parse_turn_event("failed", r#"{"message":"boom"}"#),
            VoiceTurnEvent::Failed("boom".into())
        );
        assert_eq!(
            parse_turn_event("unknown", "not-json"),
            VoiceTurnEvent::Ignore
        );
        assert_eq!(orb_class(VoicePhase::Speaking), "voice-orb speaking");
        assert!(phase_label(VoicePhase::Listening, TurnTaking::HandsFree).contains("Listening"));
    }
}
