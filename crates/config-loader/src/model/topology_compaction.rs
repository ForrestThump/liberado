//! Context-compaction and WebUI presentation settings under `[main_agent.compaction]` and `[webui]`.

use std::collections::HashMap;

use liberado_common::ModelProfile;
use serde::{Deserialize, Serialize};

/// What the Enter key does in the WebUI chat composer (`[webui] enter_key`).
///
/// The two behaviours are mutually exclusive by construction — this is an enum rather than two
/// booleans precisely because the bug that prompted it was Enter doing *both*: inserting a newline
/// and sending the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnterKey {
    /// Enter sends; Shift+Enter inserts a newline. The historical behaviour, so it is the default —
    /// a config knob that changes what an existing install does on upgrade is a bug of its own.
    #[default]
    Send,
    /// Enter inserts a newline; the Send button or Ctrl/Cmd+Enter sends. Usually what you want on a
    /// phone, where Enter is the keyboard's most reachable key and a mis-send is unrecoverable.
    Newline,
}

/// Browser-surface behaviour (`[webui]`).
///
/// Deliberately not under `main_agent`: nothing here affects authority, tools, or what any agent
/// may do. It only decides how the browser composer behaves, and it is read by the WebUI off
/// `GET /api/status` rather than through any capability path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WebUiConfig {
    /// What Enter does in the chat composer. See [`EnterKey`].
    pub enter_key: EnterKey,
}

impl WebUiConfig {
    /// Whether Enter sends, as the single bit the wire carries (`DaemonStatus::enter_sends`).
    ///
    /// The mapping lives here, beside the enum, so there is exactly one place that decides what a
    /// variant means. A caller reaching for `matches!(.., EnterKey::Send)` of its own would be a
    /// second definition, and adding a variant would then change one and not the other.
    pub fn enter_sends(&self) -> bool {
        matches!(self.enter_key, EnterKey::Send)
    }
}

/// Absolute estimated-token trigger used when no model window / percentage can be resolved
/// (no matching `[[models]]` entry, or empty models list). Matches the historical CH3 default
/// (≈ 64k window − 16k reserve).
pub const COMPACTION_TRIGGER_TOKENS_FALLBACK: u32 = 48_000;

/// Default fraction of a model's declared [`ModelProfile::context_window`] at which compaction
/// fires when no absolute `trigger_tokens` override is set (0.75 ≈ 48k on a 64k window).
pub const COMPACTION_TRIGGER_PCT_DEFAULT: f32 = 0.75;

/// Automatic context-compaction knobs (`[main_agent.compaction]`). The server resolves an effective
/// absolute `trigger_tokens` for the **face** model via
/// [`CompactionSettings::resolve_trigger_tokens`], then mirrors the rest into
/// `liberado_main_agent::CompactionConfig`.
///
/// Trigger resolution (first match wins):
/// 1. Per-model absolute: `[main_agent.compaction.models."<name>"].trigger_tokens`
/// 2. Per-model pct × that model's `[[models]].context_window`
/// 3. Global absolute: `[main_agent.compaction].trigger_tokens` (when set)
/// 4. Global `trigger_pct` × face model's `context_window`
/// 5. [`COMPACTION_TRIGGER_TOKENS_FALLBACK`] when the face model has no declared window
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompactionSettings {
    /// Master switch, default ON — a reliability guard that is opt-in is off in practice.
    pub enabled: bool,
    /// Default fraction of the face model's declared `context_window` at which compaction fires.
    /// Overridden by absolute `trigger_tokens` (global or per-model) when those are set.
    /// Clamped to `[0.0, 1.0]` at resolve time. Default [`COMPACTION_TRIGGER_PCT_DEFAULT`].
    pub trigger_pct: f32,
    /// Global absolute trigger in estimated tokens (chars/4 × 1.3). When set, overrides
    /// `trigger_pct` for any model without a more specific per-model absolute. When unset,
    /// percentage-of-window is used for models that declare `context_window`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_tokens: Option<u32>,
    /// Per-model trigger overrides, keyed by model name (same string as `[[models]].name` and/or
    /// the live face provider model slug). Absolute tokens win over pct for that model.
    #[serde(default)]
    pub models: HashMap<String, ModelCompactionSettings>,
    /// User turns kept verbatim after the summary (boundary anchored on user messages so
    /// tool-call/result pairs never split). 0 = keep nothing but the summary.
    pub keep_recent_turns: u32,
    /// Hard cap on the rolling summary's own length.
    pub summary_max_tokens: u32,
    /// Per-tool-result truncation in the transcript shown to the summarizer.
    pub tool_result_max_chars: u32,
}

/// Per-model compaction trigger overrides under `[main_agent.compaction.models."<name>"]`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelCompactionSettings {
    /// Fraction of this model's `context_window`. Ignored when `trigger_tokens` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_pct: Option<f32>,
    /// Absolute estimated-token trigger for this model only. Wins over any percentage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_tokens: Option<u32>,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            trigger_pct: COMPACTION_TRIGGER_PCT_DEFAULT,
            trigger_tokens: None,
            models: HashMap::new(),
            keep_recent_turns: 3,
            summary_max_tokens: 1_024,
            tool_result_max_chars: 2_000,
        }
    }
}

/// How [`CompactionSettings::resolve_trigger_tokens`] obtained the absolute threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactionTriggerSource {
    PerModelAbsolute,
    PerModelPct,
    GlobalAbsolute,
    GlobalPct,
    /// Hard 48k path — face model had no matching `[[models]]` window and no absolute override.
    Fallback,
}

impl CompactionSettings {
    /// Resolve the absolute estimated-token trigger for the chat face model.
    ///
    /// `face_model` is the live provider model slug (e.g. from `Provider::model()`). `models` is
    /// `topology.models` — used for `context_window` when applying a percentage.
    ///
    /// When `models` is non-empty and resolution hits [`CompactionTriggerSource::Fallback`]
    /// (slug mismatch / missing profile), emits a `tracing::warn` so operators notice that
    /// declared windows were not used.
    pub fn resolve_trigger_tokens(&self, face_model: Option<&str>, models: &[ModelProfile]) -> u32 {
        let (tokens, source) = self.resolve_trigger_tokens_with_source(face_model, models);
        if source == CompactionTriggerSource::Fallback && !models.is_empty() && face_model.is_some()
        {
            tracing::warn!(
                face_model = face_model.unwrap_or(""),
                models_configured = models.len(),
                fallback = COMPACTION_TRIGGER_TOKENS_FALLBACK,
                "face model has no matching [[models]] entry (exact name); compaction trigger \
                 using hard fallback — declare the slug under [[models]] or set trigger_tokens"
            );
        }
        tokens
    }

    /// Same as [`Self::resolve_trigger_tokens`] but returns how the value was chosen (for tests
    /// and callers that need to distinguish fallback from an intentional absolute).
    pub fn resolve_trigger_tokens_with_source(
        &self,
        face_model: Option<&str>,
        models: &[ModelProfile],
    ) -> (u32, CompactionTriggerSource) {
        let profile = face_model.and_then(|name| models.iter().find(|m| m.name == name));
        let per = face_model.and_then(|name| self.models.get(name));

        // 1. Per-model absolute
        if let Some(t) = per.and_then(|p| p.trigger_tokens) {
            return (t, CompactionTriggerSource::PerModelAbsolute);
        }
        // 2. Per-model pct × window
        if let (Some(pct), Some(p)) = (per.and_then(|m| m.trigger_pct), profile) {
            return (
                pct_of_window(p.context_window, pct),
                CompactionTriggerSource::PerModelPct,
            );
        }
        // 3. Global absolute
        if let Some(t) = self.trigger_tokens {
            return (t, CompactionTriggerSource::GlobalAbsolute);
        }
        // 4. Global pct × window
        if let Some(p) = profile {
            return (
                pct_of_window(p.context_window, self.trigger_pct),
                CompactionTriggerSource::GlobalPct,
            );
        }
        // 5. Hard fallback
        (
            COMPACTION_TRIGGER_TOKENS_FALLBACK,
            CompactionTriggerSource::Fallback,
        )
    }
}

pub(super) fn pct_of_window(context_window: u32, pct: f32) -> u32 {
    let pct = pct.clamp(0.0, 1.0);
    let n = (context_window as f64 * f64::from(pct)).floor() as u32;
    // A zero window or zero pct would fire every turn; keep a one-token floor so the math is
    // defined. Operators who want "always compact" can set `trigger_tokens = 1`.
    n.max(1)
}
