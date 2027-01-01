//! `[voice]` in `topology.toml` — STT, TTS, and fast-chat voice provider fallback chains.

use std::collections::HashSet;

use liberado_common::{Error, Result};
use serde::{Deserialize, Serialize};

pub const DEFAULT_VOICE_NAME: &str = "af_heart";
pub const DEFAULT_VOICE_SYSTEM_HINT: &str = "You are in a live spoken voice conversation. \
Reply in concise, natural spoken prose (1 to 3 short sentences when possible). \
Avoid markdown tables, bullet lists, code fences, or raw URLs.";
pub const DEFAULT_STT_TIMEOUT_SECS: u64 = 15;
pub const DEFAULT_TTS_TIMEOUT_SECS: u64 = 15;
pub const DEFAULT_LLM_TIMEOUT_SECS: u64 = 25;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSttKind {
    #[default]
    Openai,
    Gemini,
    Openrouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceTtsKind {
    #[default]
    Openai,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSttProvider {
    pub name: String,
    pub kind: VoiceSttKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    pub timeout_secs: u64,
}

impl Default for VoiceSttProvider {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: VoiceSttKind::Openai,
            base_url: None,
            model: String::new(),
            api_key_env: None,
            timeout_secs: DEFAULT_STT_TIMEOUT_SECS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceTtsProvider {
    pub name: String,
    pub kind: VoiceTtsKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    pub timeout_secs: u64,
}

impl Default for VoiceTtsProvider {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: VoiceTtsKind::Openai,
            base_url: None,
            model: String::new(),
            voice: None,
            api_key_env: None,
            timeout_secs: DEFAULT_TTS_TIMEOUT_SECS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceLlmProvider {
    pub name: String,
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    pub timeout_secs: u64,
}

impl Default for VoiceLlmProvider {
    fn default() -> Self {
        Self {
            name: String::new(),
            base_url: String::new(),
            model: String::new(),
            api_key_env: None,
            timeout_secs: DEFAULT_LLM_TIMEOUT_SECS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    /// Default TTS voice id (e.g. `af_heart` for Kokoro, `Kore` for Gemini).
    pub default_voice: String,
    /// Concise spoken-prose hint applied during live Speech Mode turns.
    pub system_prompt_hint: String,
    /// Ordered STT fallback chain; first succeeding backend wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stt: Vec<VoiceSttProvider>,
    /// Ordered TTS fallback chain; first succeeding backend wins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tts: Vec<VoiceTtsProvider>,
    /// Ordered OpenAI-compatible LLM chain for Speech Mode Fast / No-tools turns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub llm: Vec<VoiceLlmProvider>,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            default_voice: DEFAULT_VOICE_NAME.into(),
            system_prompt_hint: DEFAULT_VOICE_SYSTEM_HINT.into(),
            stt: Vec::new(),
            tts: Vec::new(),
            llm: Vec::new(),
        }
    }
}

fn check_provider_common(
    section: &str,
    name: &str,
    model: &str,
    timeout_secs: u64,
    seen: &mut HashSet<String>,
) -> Result<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(Error::Config(format!("{section}.name must not be empty")));
    }
    if !seen.insert(trimmed.to_string()) {
        return Err(Error::Config(format!(
            "{section} contains duplicate provider name '{trimmed}'"
        )));
    }
    if model.trim().is_empty() {
        return Err(Error::Config(format!(
            "{section}[{trimmed}].model must not be empty"
        )));
    }
    if timeout_secs == 0 {
        return Err(Error::Config(format!(
            "{section}[{trimmed}].timeout_secs must be at least 1"
        )));
    }
    Ok(())
}

fn require_base_url(section: &str, name: &str, url: Option<&str>) -> Result<()> {
    if url.map(str::trim).unwrap_or("").is_empty() {
        return Err(Error::Config(format!(
            "{section}[{name}].base_url is required for this provider kind"
        )));
    }
    Ok(())
}

pub fn validate_voice_config(voice: &VoiceConfig) -> Result<()> {
    let mut seen_stt = HashSet::new();
    for p in &voice.stt {
        check_provider_common(
            "voice.stt",
            &p.name,
            &p.model,
            p.timeout_secs,
            &mut seen_stt,
        )?;
        if matches!(p.kind, VoiceSttKind::Openai | VoiceSttKind::Openrouter) {
            require_base_url("voice.stt", p.name.trim(), p.base_url.as_deref())?;
        }
    }
    let mut seen_tts = HashSet::new();
    for p in &voice.tts {
        check_provider_common(
            "voice.tts",
            &p.name,
            &p.model,
            p.timeout_secs,
            &mut seen_tts,
        )?;
        if matches!(p.kind, VoiceTtsKind::Openai) {
            require_base_url("voice.tts", p.name.trim(), p.base_url.as_deref())?;
        }
    }
    let mut seen_llm = HashSet::new();
    for p in &voice.llm {
        check_provider_common(
            "voice.llm",
            &p.name,
            &p.model,
            p.timeout_secs,
            &mut seen_llm,
        )?;
        require_base_url("voice.llm", p.name.trim(), Some(p.base_url.as_str()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Topology;

    #[test]
    fn voice_config_parses_and_validates_fallback_chains() {
        let toml_src = r#"
vault_path = "/vault"

[voice]
default_voice = "af_bella"

[[voice.stt]]
name = "local-gpu"
kind = "openai"
base_url = "http://192.168.0.94:8400/v1"
model = "parakeet-tdt-0.6b-v3"
timeout_secs = 8

[[voice.stt]]
name = "gemini"
kind = "gemini"
model = "gemini-3.5-flash-lite"
api_key_env = "GEMINI_API_KEY"

[[voice.tts]]
name = "local-gpu"
kind = "openai"
base_url = "http://192.168.0.94:8400/v1"
model = "kokoro-v1"
voice = "af_heart"

[[voice.tts]]
name = "gemini"
kind = "gemini"
model = "gemini-2.5-flash-preview-tts"
voice = "Kore"
api_key_env = "GEMINI_API_KEY"

[[voice.llm]]
name = "local-gpu"
base_url = "http://192.168.0.94:8400/v1"
model = "qwen3.5:9b"
"#;
        let topo: Topology = toml::from_str(toml_src).expect("valid topology with [voice]");
        assert_eq!(topo.voice.default_voice, "af_bella");
        assert_eq!(topo.voice.stt.len(), 2);
        assert_eq!(topo.voice.tts.len(), 2);
        assert_eq!(topo.voice.llm.len(), 1);
        validate_voice_config(&topo.voice).expect("voice config passes validation");
    }

    #[test]
    fn voice_config_validation_rejects_bad_entries() {
        let mut cfg = VoiceConfig::default();
        assert!(validate_voice_config(&cfg).is_ok());

        // OpenAI STT without base_url fails
        cfg.stt.push(VoiceSttProvider {
            name: "local".into(),
            kind: VoiceSttKind::Openai,
            base_url: None,
            model: "parakeet".into(),
            api_key_env: None,
            timeout_secs: 5,
        });
        assert!(validate_voice_config(&cfg).is_err());

        // Duplicate name fails
        cfg.stt[0].base_url = Some("http://localhost:8400/v1".into());
        cfg.stt.push(cfg.stt[0].clone());
        assert!(validate_voice_config(&cfg).is_err());
        cfg.stt.pop();

        // Zero timeout fails
        cfg.stt[0].timeout_secs = 0;
        assert!(validate_voice_config(&cfg).is_err());
        cfg.stt[0].timeout_secs = 8;

        // Empty model fails
        cfg.stt[0].model.clear();
        assert!(validate_voice_config(&cfg).is_err());
        cfg.stt[0].model = "parakeet".into();

        // Empty name fails
        cfg.stt[0].name.clear();
        assert!(validate_voice_config(&cfg).is_err());
        cfg.stt[0].name = "local".into();

        // TTS OpenAI without base_url fails
        cfg.tts.push(VoiceTtsProvider {
            name: "local-tts".into(),
            kind: VoiceTtsKind::Openai,
            base_url: None,
            model: "kokoro-v1".into(),
            voice: None,
            api_key_env: None,
            timeout_secs: 10,
        });
        assert!(validate_voice_config(&cfg).is_err());
        cfg.tts.clear();

        // LLM without base_url fails
        cfg.llm.push(VoiceLlmProvider {
            name: "local-llm".into(),
            base_url: " ".into(),
            model: "qwen3.5:9b".into(),
            api_key_env: None,
            timeout_secs: 10,
        });
        assert!(validate_voice_config(&cfg).is_err());
    }
}
