//! Provider profiles, role overrides, tool surfacing, and `[main_agent]` / `[acp]` settings.

use liberado_common::ReasoningLevel;
use serde::{Deserialize, Serialize};

#[cfg(doc)]
use super::Topology;
use super::topology_compaction::CompactionSettings;

/// The one tool call that lands a `Delivery::Vault` report.
///
/// Declared rather than inferred. The orchestrator is kernel-layer and cannot depend on
/// `liberado-vault`, so it reaches the vault the same way everything else does — through an MCP
/// tool — and it therefore has to be told *which* tool, and what the argument is called. Guessing
/// `write_note(path, content)` would work for TurboVault today and fail silently the moment the
/// vault MCP is swapped, which is the failure mode Decision 14 exists to prevent: a declared,
/// boot-validated sink turns "the report vanished" into "the daemon refused to start".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportSinkConfig {
    /// The `[[mcps]]` entry (by `name`) that owns the write tool. Must exist, and must not be
    /// `read_only` — validated at load.
    pub mcp: String,
    /// Bare tool name on that MCP (e.g. `"write_note"`). When the MCP declares `write_tools`, this
    /// must be one of them — otherwise the "sink" would be a read, and the report would go nowhere
    /// while reporting success.
    pub tool: String,
    /// Argument carrying the destination path. Defaults to `"path"`.
    #[serde(default = "default_path_arg")]
    pub path_arg: String,
    /// Argument carrying the report body. Defaults to `"content"`.
    #[serde(default = "default_content_arg")]
    pub content_arg: String,
}

pub(super) fn default_path_arg() -> String {
    "path".to_string()
}

pub(super) fn default_content_arg() -> String {
    "content".to_string()
}

/// Per-role overrides for the execution path. All fields optional; unset = inherit the global
/// provider + its model, and leave sampling to the per-call defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleOverride {
    /// Which declared `[[topology.providers]]` entry (by `name`) serves this role. `None` → the
    /// global [`Topology::provider`]. Validated against `providers` in `Config::validate`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Model slug to send for this role (e.g. `"deepseek/deepseek-v3-flash"`). `None` → the
    /// provider profile's env/default model. Free-form (any slug the backend accepts), like the
    /// `*_MODEL` env vars — not required to be a declared `[[topology.models]]` entry.
    ///
    /// An id that contains `/` fails load unless this role's provider (or `topology.provider`)
    /// has a `default_model` that also contains `/`. Startup does not call `list_models`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Sampling temperature for this role. When set, it **overrides** the per-call temperature
    /// (e.g. the dispatcher's pinned 0). `None` → leave per-call behavior unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Reasoning ("thinking") level for this role. `None` → provider/model default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningLevel>,
}

/// Default Gemini Decisions API endpoint for fast pre-turn tool and skill surfacing.
pub const DEFAULT_GEMINI_DECISIONS_ENDPOINT: &str =
    "https://generativelanguage.googleapis.com/v1beta/decisions";

/// Default model name for the Gemini Decisions API tool surfacer.
pub const DEFAULT_GEMINI_DECISION_MODEL: &str = "gemini-decision-2";

/// Pre-turn tool and skill surfacing settings (`[main_agent.tool_surfacing]`).
///
/// The surfacer is an advisor, never a grantor: it only selects from tools the session already
/// holds under `policy.toml`, and `tool_search` stays available so the agent can discover any
/// remaining granted tool on demand.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ToolSurfacingConfig {
    /// Enable pre-turn tool and skill surfacing with `tool_search`. Default `true`.
    pub enabled: bool,
    /// Surfacer backend: `"local"` (default — deterministic local keyword scorer with zero external
    /// network egress) or `"gemini_decisions"` (explicit opt-in: sends the user message, recent
    /// context, and granted tool/skill descriptions to Google's Decisions API; falls back to
    /// `"local"` if the key is unset or errors).
    pub provider: String,
    /// Decision model name sent to the Gemini Decisions API (default `"gemini-decision-2"`).
    pub model: String,
    /// Full HTTP endpoint for the Decisions API.
    pub endpoint: String,
    /// Environment variable holding the Gemini API key (default `"GEMINI_API_KEY"`).
    pub api_key_env: String,
    /// Minimum calibrated probability (`0.0..=1.0`) to surface a tool or skill.
    pub threshold: f64,
    /// Maximum surfaced tools per turn (excluding always-on tools and `tool_search`).
    pub max_tools: usize,
    /// Maximum surfaced skills injected per turn.
    pub max_skills: usize,
    /// HTTP timeout in milliseconds before falling back to local keyword surfacing.
    pub timeout_ms: u64,
    /// Optional exact tool names or MCP prefixes (`"liberado-life:"`) always surfaced when granted.
    pub always_surface: Vec<String>,
    /// Optional extra directories to scan for personal Markdown skills (`SKILL.md` or `*.md`).
    pub skills_dirs: Vec<String>,
}

impl Default for ToolSurfacingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: "local".to_string(),
            model: DEFAULT_GEMINI_DECISION_MODEL.to_string(),
            endpoint: DEFAULT_GEMINI_DECISIONS_ENDPOINT.to_string(),
            api_key_env: "GEMINI_API_KEY".to_string(),
            threshold: 0.45,
            max_tools: 12,
            max_skills: 3,
            timeout_ms: 2000,
            always_surface: Vec::new(),
            skills_dirs: Vec::new(),
        }
    }
}

/// Chat main-agent surface: direct personal loop with pre-turn tool surfacing and `tool_search`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MainAgentConfig {
    /// When `false` (default), the main agent runs directly in one loop with pre-turn tool/skill
    /// surfacing (`tool_surfacing`) and on-demand `tool_search`, avoiding the 3-hop delegation tax.
    ///
    /// When `true` (opt-in legacy mode), the main agent acts as a thin face agent calling
    /// `delegate` into the dispatcher/orchestrator.
    pub delegation_mode: bool,
    /// Optional full override of the main-agent system prompt. When unset, uses the built-in
    /// direct personal prompt (when `delegation_mode` is false) or the face-agent prompt otherwise.
    pub system_prompt: Option<String>,
    /// Tool-using turns allowed for one conversation response. `None` →
    /// `liberado_executor::DEFAULT_MAX_TURNS`. The executor grants one additional tool-free turn
    /// only to summarize when this ceiling is reached.
    pub max_turns: Option<u32>,
    /// Automatic context compaction for long conversations (CH3). See
    /// `docs/spec/reference/tuning.md`. All fields defaulted; an absent table is the shipped
    /// behavior (compaction on).
    pub compaction: CompactionSettings,
    /// Pre-turn tool and skill surfacing (Gemini Decision 2 + local fallback + `tool_search`).
    pub tool_surfacing: ToolSurfacingConfig,
}

/// The two backends this system has always shipped with, as literal defaults — deliberately
/// plain string literals here rather than `liberado_provider_openai_compat::OpenAiCompatibleProvider`'s
/// constants: this crate must not depend on a concrete provider crate (that would invert the
/// intended layering, config is foundational, providers are not).
pub(crate) fn default_providers() -> Vec<ProviderProfile> {
    vec![
        ProviderProfile {
            name: "deepseek".to_string(),
            kind: ProviderKind::OpenAiCompat,
            base_url: "https://api.deepseek.com".to_string(),
            default_model: "deepseek-chat".to_string(),
            api_key_env: "DEEPSEEK_API_KEY".to_string(),
            model_env: Some("DEEPSEEK_MODEL".to_string()),
            extra_client_error_status: Vec::new(),
            fallback: None,
        },
        ProviderProfile {
            name: "openrouter".to_string(),
            kind: ProviderKind::OpenAiCompat,
            base_url: "https://openrouter.ai/api/v1".to_string(),
            default_model: "openai/gpt-4o-mini".to_string(),
            api_key_env: "OPENROUTER_API_KEY".to_string(),
            model_env: Some("OPENROUTER_MODEL".to_string()),
            extra_client_error_status: vec![402],
            fallback: None,
        },
    ]
}

/// `[acp]` — the ACP bridge (`liberado-acp`), the agent Paseo and other ACP editors spawn.
///
/// A typed section rather than an opaque pack blob: the bridge is a composition root, not a domain
/// pack, so it does not own a config *vocabulary* the way `[tuning.coder]` does — it needs the same
/// couple of knobs `[main_agent]` needs, and is modelled on it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AcpConfig {
    /// Full override of the ACP chat-mode system prompt. Unset uses the built-in prompt.
    ///
    /// Config rather than an environment variable on purpose. An editor launches this binary with
    /// a fixed argv and a small env block written into `~/.paseo/config.json`; a prompt is prose
    /// that wants editing, version control and diffing, none of which survive being pasted into a
    /// JSON string in another tool's config file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Executor turn budget for ACP sessions. Unset uses the bridge default (50).
    ///
    /// Here for the same reason as the prompt: it is a tuning decision about this deployment, not
    /// a per-launch argument, and it was previously reachable only through `LIBERADO_ACP_MAX_TURNS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
}

/// How a declared provider is constructed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderKind {
    /// Any OpenAI-compatible chat-completions endpoint (`base_url` + `api_key_env`).
    #[default]
    OpenAiCompat,
    /// In-process ranked free-model router; uses its own provider keys and ignores the
    /// OpenAI-compatible fields.
    FreeRouter,
}

/// One declared inference backend — everything `liberado-provider-openai-compat`'s generic
/// `OpenAiCompatibleProvider::from_env` needs to construct a provider for it. Adding a backend
/// this system has never shipped with (OpenAI direct, Groq, Together, ...) is one more entry here,
/// not a new Rust crate — see [`Topology::providers`]'s own doc comment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderProfile {
    /// Matched against `topology.provider` to select this entry.
    pub name: String,
    /// Backend implementation. Defaults to the generic OpenAI-compatible client.
    #[serde(default)]
    pub kind: ProviderKind,
    #[serde(default)]
    pub base_url: String,
    /// Used when `model_env` is absent, or set but not present in the environment.
    pub default_model: String,
    /// Env var holding the API key.
    #[serde(default)]
    pub api_key_env: String,
    /// Env var that overrides `default_model` when present — `None` if this backend has no such
    /// override convention.
    #[serde(default)]
    pub model_env: Option<String>,
    /// Status codes beyond the common OpenAI-compatible set this backend's API treats as a client
    /// error rather than a generic transport failure (e.g. OpenRouter's `402` for insufficient
    /// account credits).
    #[serde(default)]
    pub extra_client_error_status: Vec<u16>,
    /// Optional cross-provider fallback: when this provider returns a status in
    /// [`ProviderFallback::on_status`], the same request is retried once on the named provider
    /// with `model` substituted. Failure-of-fallback is propagated to the caller — never silently
    /// masked. See [`ProviderFallback`] for the rule set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ProviderFallback>,
}

/// Cross-provider fallback wiring for a [`ProviderProfile`].
///
/// A fallback is named (must match another `[[topology.providers]]` entry), may pin a different
/// model, and only triggers on a status code in [`Self::on_status`]. Status codes NOT in the list
/// (notably `400`/`401`/`403`/`404`/`422`) are returned to the caller unchanged — config and auth
/// errors are never silently downgraded to a different provider, since masking them trades a
/// legible failure for a paid-but-wrong reply.
///
/// The default `on_status` is the conservative transient/usage set: `402`, `408`, `425`, `429`,
/// `500`, `502`, `503`, `504`. Override per-provider to add or remove codes for backends whose
/// "out of usage" surface is something else (e.g. a `451` legal block).
///
/// Only the **initial response** status triggers fallback. Streaming responses that start `200`
/// then fail mid-stream cannot be retried mid-stream — that limitation is intrinsic to streaming,
/// not a missing feature, and the fallback rule above is therefore scoped to the response that
/// decides whether the call is going to succeed at all.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderFallback {
    /// Name of another [`ProviderProfile`] in the same `[[topology.providers]]` table.
    /// Validated to exist at config-load time (see `Config::validate_providers`); self-reference
    /// is rejected because a fallback that points back at its own provider is an unconditional
    /// loop on every failure.
    pub provider: String,
    /// Model slug to use on the fallback provider, overriding that provider's `default_model`
    /// (or its `model_env`, if set). `None` keeps the fallback provider's own default.
    ///
    /// A slug that contains `/` fails load unless this fallback provider's `default_model`
    /// also contains `/`. Catalogs are not fetched at startup (`validate_model_routes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// HTTP status codes that trigger fallback. Defaults to the transient/usage set documented
    /// on the struct.
    #[serde(default = "default_fallback_status_codes")]
    pub on_status: Vec<u16>,
}

fn default_fallback_status_codes() -> Vec<u16> {
    vec![402, 408, 425, 429, 500, 502, 503, 504]
}
