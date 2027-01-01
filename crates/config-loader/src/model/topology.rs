//! Topology section: vault, providers, pools, profiles, schedules, hooks, MCPs.

use std::collections::HashMap;
use std::path::PathBuf;

use super::life::LifeConfig;
pub use super::schedule_form::CronSchedule;
use super::shepherd::ShepherdConfig;
use super::spend_limits::SpendLimitConfig;
use super::vault_reminders::VaultRemindersConfig;
use super::weekly_spending::WeeklySpendingConfig;
use liberado_common::{ModelProfile, ModelRole, UserTimezone};
use serde::{Deserialize, Serialize};

#[path = "topology_compaction.rs"]
mod topology_compaction;
#[path = "topology_mcps.rs"]
mod topology_mcps;
#[path = "topology_profiles.rs"]
mod topology_profiles;
#[path = "topology_providers.rs"]
mod topology_providers;

pub use topology_compaction::{
    COMPACTION_TRIGGER_PCT_DEFAULT, COMPACTION_TRIGGER_TOKENS_FALLBACK, CompactionSettings,
    CompactionTriggerSource, EnterKey, ModelCompactionSettings, WebUiConfig,
};
pub use topology_mcps::{
    HookConfig, McpConfig, McpTransport, ToolImpact, managed_binary_path, resolve_declared_zone,
};
pub(crate) use topology_profiles::empty_table;
pub use topology_profiles::{
    McpGrant, PoolConfig, PreflightProfileConfig, PreflightStepConfig, ProjectConfig,
    ProjectPreflightConfig, SessionProfile,
};
pub(crate) use topology_providers::default_providers;
pub use topology_providers::{
    AcpConfig, DEFAULT_GEMINI_DECISION_MODEL, DEFAULT_GEMINI_DECISIONS_ENDPOINT, MainAgentConfig,
    ProviderFallback, ProviderKind, ProviderProfile, ReportSinkConfig, RoleOverride,
    ToolSurfacingConfig,
};

fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Topology — wiring (homelab-local). No universal Default for deployment-specific
// fields like the vault path; `validate` enforces their presence.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Topology {
    /// Path to the Obsidian vault (the source of truth). Required.
    pub vault_path: PathBuf,
    /// Name Obsidian expects in `obsidian://open?vault=…` URIs. Defaults to the final component of
    /// [`Self::vault_path`] when unset.
    #[serde(default)]
    pub obsidian_vault_name: Option<String>,
    /// Operator's IANA timezone — **single source of truth** for local wall-clock across Liberado
    /// (e.g. `America/Chicago` for US Central / Texas CDT). Used when stamping "Local time: …"
    /// onto cron/webhook goals and available via [`Topology::user_timezone`] / [`UserTimezone`]
    /// anywhere a caller wants to inject now into agent context. **Not** applied to cron
    /// *expressions* (those remain UTC); only to human-facing local-time context.
    /// Default: [`liberado_common::DEFAULT_TIMEZONE`] (`America/Chicago`). Validated at load time.
    pub timezone: String,
    /// Unix domain socket the daemon listens on for TUI/client attach (Decision 2).
    pub daemon_socket: PathBuf,
    /// Which declared `providers` entry (by `name`) supplies inference. Provider-agnostic
    /// scaffolding (Decision 9/13) — validated against `providers` in `Config::validate`.
    pub provider: String,
    /// Declared inference backends — base URL, default model, and env var names for each. Adding
    /// a new OpenAI-compatible backend (OpenAI direct, Groq, Together, ...) is a new entry here,
    /// not a new crate: every backend is built by the single, generic
    /// `liberado-provider-openai-compat`.
    /// Seeded with `deepseek`/`openrouter` by default so an empty/absent config still boots exactly
    /// as before this field existed.
    pub providers: Vec<ProviderProfile>,
    /// `[acp]` — the ACP bridge Paseo spawns. Absent = built-in defaults.
    #[serde(default)]
    pub acp: AcpConfig,
    /// `[api]` — where the HTTP control plane listens, which credentials reach it, and which
    /// browser origins may call it. Absent = loopback with no credential, which is the only
    /// shape that needs none.
    #[serde(default)]
    pub api: crate::model::ApiConfig,
    /// Monthly API spend limits keyed by provider bucket (e.g. `provider = "gemini"`,
    /// `monthly_limit_usd = 9.50`, `reset_day = 25`). Absent = no local spend cap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spend_limits: Vec<SpendLimitConfig>,
    /// Declared model profiles available to the system.
    pub models: Vec<ModelProfile>,
    /// Which model (by name) fills each role. Validated against the capability floors.
    pub model_roles: HashMap<ModelRole, String>,
    /// Enabled MCP servers (each carries the routing + risk metadata the dispatcher needs).
    pub mcps: Vec<McpConfig>,
    /// Enabled external webhook hooks (Decision 6/18/19) — each is reachable at
    /// `POST /api/hooks/{name}` and dispatches `goal` through the same reactive pipeline a vault
    /// change or cron firing does.
    pub hooks: Vec<HookConfig>,
    /// Cron schedules (Decision 18/19) — each fires on its own timer and dispatches `goal` through
    /// the same reactive pipeline a vault change does (`liberado-cron`'s `CronEventSource`).
    pub schedules: Vec<CronSchedule>,
    /// Minute-tick reminders from vault notes. Default off.
    #[serde(default)]
    pub vault_reminders: VaultRemindersConfig,
    /// Monday spending reminder. Default off. See `docs/spec/config-spec.md`.
    #[serde(default)]
    pub weekly_spending: WeeklySpendingConfig,
    /// `[life]` — Obsidian vault paths for tasks, habits, calendar events, and daily notes.
    #[serde(default)]
    pub life: LifeConfig,
    /// Named dispatcher/executor pools (Decision 18 checkpoint #3) — each gets its own
    /// `Policy::capabilities_for(name)` authority boundary, sharing the same provider/tuning/MCP
    /// registry as everything else. The always-present `"default"` pool (today's single-dispatcher
    /// behavior) doesn't need to be declared here unless referenced for clarity; only *additional*
    /// pools need an entry so `CronSchedule.pool`/`HookConfig.pool` have something to validate
    /// against.
    pub pools: Vec<PoolConfig>,
    /// Named session profiles (session-focus S6) — "run pack X wearing hat Y", where the hat is a
    /// capability grant key plus opaque pack overrides. Declaring none keeps today's behavior: a
    /// session's authority is `capabilities_for(<domain>)`.
    #[serde(default)]
    pub session_profiles: Vec<SessionProfile>,
    /// Declared coding project roots (coding-tui S3 / G4). A coding goal may only touch a path that
    /// resolves inside one of these; undeclared directories are refused (fail-closed). Empty means no
    /// real repo is authorized — only ephemeral temp workspaces (no `project` / `workspace_root`
    /// in the goal payload) remain allowed.
    #[serde(default)]
    pub projects: Vec<ProjectConfig>,
    /// Forge-side policy for unattended pull-request repair and review.
    #[serde(default)]
    pub shepherd: ShepherdConfig,
    /// How the conversational main agent presents itself and which tools it sees.
    /// Default: human-interfacer + built-in `delegate` tool (specialist MCPs stay on the dispatcher).
    pub main_agent: MainAgentConfig,
    /// Browser-surface behaviour (`[webui]`). Presentation only — nothing here grants authority or
    /// changes what an agent may do, which is why it sits outside `main_agent`.
    #[serde(default)]
    pub webui: WebUiConfig,
    /// `[voice]` — STT, TTS, and Fast-mode LLM provider fallback chains for live WebUI Speech Mode.
    #[serde(default)]
    pub voice: super::VoiceConfig,
    /// Per-role provider/model/sampling overrides (the execution-path tuning knobs). Keyed by
    /// [`ModelRole`] (`main_agent` = chat face, `dispatcher` = router, `subagent` = orchestrator/
    /// worker). Each field is optional and falls back to [`Self::provider`] + that provider's
    /// model/defaults, so an empty table is exactly today's single-model behavior. Lets the operator
    /// tier models (fast/cheap router, strong worker) and dial thinking/temperature per role from
    /// config — no rebuild.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub roles: HashMap<ModelRole, RoleOverride>,

    /// Turn ceiling for the short adaptive `ExecuteDirect` worker. `None` →
    /// `liberado_orchestrator::DIRECT_MAX_TURNS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_max_turns: Option<u32>,

    /// Turn ceiling for a normal acting subagent. `None` →
    /// `liberado_executor::DEFAULT_MAX_TURNS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_max_turns: Option<u32>,

    /// Turn ceiling for a **read-only** subagent — research, review, summarisation. `None` →
    /// `liberado_orchestrator::RESEARCH_MAX_TURNS`.
    ///
    /// Gathering work is turn-hungry in a way acting work is not: a live deep-research run spent
    /// all 8 of the general subagent turns on ~28 searches and never reached its write-up. A
    /// read-only run cannot leave anything half-changed, so the only cost of a high ceiling is
    /// tokens. Tunable here rather than compiled in, like the per-role model settings above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research_max_turns: Option<u32>,

    /// Which MCP tool writes a `Delivery::Vault` report. `None` → vault delivery is unavailable and
    /// every report is summarized by the main agent (exactly the behaviour before this existed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_sink: Option<ReportSinkConfig>,
}

#[cfg(test)]
#[path = "topology_turn_budget_tests.rs"]
mod turn_budget_config_tests;

impl Topology {
    /// Resolve [`Self::timezone`] to a validated [`UserTimezone`].
    ///
    /// Prefer this (or the clock on the running daemon) over re-parsing the string at call sites.
    /// Load-time `Config::validate` already rejects unknown names, so in a booted daemon this
    /// is infallible unless the string was mutated after load.
    pub fn user_timezone(
        &self,
    ) -> std::result::Result<UserTimezone, liberado_common::UnknownTimezone> {
        UserTimezone::parse(&self.timezone)
    }
}

#[cfg(test)]
#[path = "topology_tests.rs"]
mod topology_tests;
