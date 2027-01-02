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

/// Streaming stripper for inline `<think>...</think>` reasoning spans in Agent SSE tokens.
#[derive(Debug, Default)]
pub struct ThinkStripper {
    in_think: bool,
    buf: String,
}

impl ThinkStripper {
    pub fn push(&mut self, delta: &str) -> String {
        self.buf.push_str(delta);
        let mut out = String::new();
        loop {
            if self.in_think {
                if let Some(end) = self.buf.find("</think>") {
                    self.buf.drain(..end + "</think>".len());
                    self.in_think = false;
                } else {
                    let mut keep = self.buf.len().saturating_sub(8);
                    while keep > 0 && !self.buf.is_char_boundary(keep) {
                        keep -= 1;
                    }
                    self.buf.drain(..keep);
                    break;
                }
            } else if let Some(start) = self.buf.find("<think>") {
                out.push_str(&self.buf[..start]);
                self.buf.drain(..start + "<think>".len());
                self.in_think = true;
            } else {
                let safe = self.buf.len().saturating_sub(7);
                let mut cut = safe;
                while cut > 0 && !self.buf.is_char_boundary(cut) {
                    cut -= 1;
                }
                if cut > 0 {
                    out.push_str(&self.buf[..cut]);
                    self.buf.drain(..cut);
                }
                break;
            }
        }
        out
    }

    pub fn finish(&mut self) -> String {
        if self.in_think {
            self.buf.clear();
            String::new()
        } else {
            std::mem::take(&mut self.buf)
        }
    }
}

pub fn parse_turn_event(event_name: &str, payload: &str) -> VoiceTurnEvent {
    let parsed = serde_json::from_str::<Value>(payload).ok();
    match event_name {
        "session" => {
            let id = parsed
                .as_ref()
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str)
                .unwrap_or(payload)
                .trim();
            if id.is_empty() {
                VoiceTurnEvent::Ignore
            } else {
                VoiceTurnEvent::Session(id.to_string())
            }
        }
        "meta" => {
            let Some(val) = parsed else {
                return VoiceTurnEvent::Ignore;
            };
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
        "token" => {
            let text = parsed
                .as_ref()
                .and_then(|v| v.get("text"))
                .and_then(Value::as_str)
                .unwrap_or(payload);
            if text.is_empty() {
                VoiceTurnEvent::Ignore
            } else {
                VoiceTurnEvent::Token(text.to_string())
            }
        }
        "tool_started" => parsed
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .map(|s| VoiceTurnEvent::ToolStarted(s.to_string()))
            .unwrap_or(VoiceTurnEvent::Ignore),
        "tool_finished" => parsed
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(Value::as_str)
            .map(|s| VoiceTurnEvent::ToolFinished(s.to_string()))
            .unwrap_or(VoiceTurnEvent::Ignore),
        "session_finished" | "done" => VoiceTurnEvent::Finished,
        "failed" | "error" => {
            let msg = parsed
                .as_ref()
                .and_then(|v| v.get("message").or_else(|| v.get("error")))
                .and_then(Value::as_str)
                .unwrap_or_else(|| {
                    if payload.trim().is_empty() {
                        "Voice turn failed."
                    } else {
                        payload.trim()
                    }
                });
            VoiceTurnEvent::Failed(msg.to_string())
        }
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
            parse_turn_event("session", "01RAWULID"),
            VoiceTurnEvent::Session("01RAWULID".into())
        );
        assert_eq!(
            parse_turn_event("token", " world"),
            VoiceTurnEvent::Token(" world".into())
        );
        assert_eq!(
            parse_turn_event("failed", "plain error"),
            VoiceTurnEvent::Failed("plain error".into())
        );
        assert_eq!(
            parse_turn_event("unknown", "not-json"),
            VoiceTurnEvent::Ignore
        );
        let mut stripper = ThinkStripper::default();
        let mut spoken = stripper.push("Hello <thi");
        spoken.push_str(&stripper.push("nk>internal reasoning</think> world!"));
        spoken.push_str(&stripper.finish());
        assert_eq!(spoken, "Hello  world!");
        assert_eq!(orb_class(VoicePhase::Speaking), "voice-orb speaking");
        assert!(phase_label(VoicePhase::Listening, TurnTaking::HandsFree).contains("Listening"));
    }
}
