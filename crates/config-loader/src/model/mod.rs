//! The typed config model (Decision 14), split by section for maintainability.
//!
//! - [`api`]: `[api]` — bind address, API credentials, allowed browser origins
//! - [`config`]: top-level [`Config`]
//! - [`topology`]: vault, providers, pools, profiles, schedules, hooks, MCPs
//! - [`policy`]: zones and grants
//! - [`tuning`]: dispatch/context/concurrency and surface tunables
//! - [`builder`]: [`ConfigBuilder`] for tests

mod api;
mod builder;
mod config;
mod config_builtin_editor;
mod config_model_route;
mod config_profile_provider;
mod config_readonly_delegation;
mod config_tuning_bounds;
mod config_turn_budgets;
mod life;
mod policy;
mod reminders;
mod schedule_form;
mod schedule_rules;
mod shepherd;
mod spend_limits;
mod topology;
mod topology_default;
mod tuning;
mod vault_reminders;
mod voice;
mod weekly_spending;

pub use api::{ApiClientConfig, ApiConfig, CredentialRef, DEFAULT_BIND, WebAuthnConfig};
pub use builder::ConfigBuilder;
pub use config::{CodingAuthError, CodingWorkspaceAuth, Config, GrantParts, ResolvedProfile};
pub use config_builtin_editor::BUILTIN_AUTOMATION_EDITOR_PROFILE;
pub use life::{
    DEFAULT_CALENDAR_DIR, DEFAULT_DAILY_NOTE_PATTERN, DEFAULT_HABITS_FILE, DEFAULT_TASKS_INBOX,
    LifeConfig,
};
pub use policy::{Grant, Policy, ZonePolicy};
pub use reminders::{CatchUpPolicy, ReminderChannelsConfig, RemindersConfig};
pub use schedule_form::{ScheduleCatchUpSpec, ScheduleTiming};
pub use shepherd::{
    ShepherdAuthConfig, ShepherdConfig, ShepherdProjectConfig, ShepherdReviewConfig,
};
pub use spend_limits::SpendLimitConfig;
pub use topology::{
    AcpConfig, COMPACTION_TRIGGER_PCT_DEFAULT, COMPACTION_TRIGGER_TOKENS_FALLBACK,
    CompactionSettings, CompactionTriggerSource, CronSchedule, DEFAULT_GEMINI_DECISION_MODEL,
    DEFAULT_GEMINI_DECISIONS_ENDPOINT, EnterKey, HookConfig, MainAgentConfig, McpConfig, McpGrant,
    McpTransport, ModelCompactionSettings, PoolConfig, PreflightProfileConfig, PreflightStepConfig,
    ProjectConfig, ProjectPreflightConfig, ProviderFallback, ProviderKind, ProviderProfile,
    ReportSinkConfig, RoleOverride, SessionProfile, ToolImpact, ToolSurfacingConfig, Topology,
    WebUiConfig, managed_binary_path, resolve_declared_zone,
};
pub use tuning::{
    AgentWorkspaceTuning, CURRENT_SCHEMA_VERSION, CaptureTuning, ChatTuning, ConcurrencyTuning,
    ContextTuning, CronDeliveryTuning, DispatchTuning, MaintenanceTuning, McpPoolingTuning,
    ProposalTuning, SubagentIsolation, TelegramApprovalsTuning, Tuning,
};
pub use vault_reminders::VaultRemindersConfig;
pub use voice::{
    DEFAULT_LLM_TIMEOUT_SECS, DEFAULT_STT_TIMEOUT_SECS, DEFAULT_TTS_TIMEOUT_SECS,
    DEFAULT_VOICE_NAME, DEFAULT_VOICE_SYSTEM_HINT, VoiceConfig, VoiceLlmProvider, VoiceSttKind,
    VoiceSttProvider, VoiceTtsKind, VoiceTtsProvider, validate_voice_config,
};
pub use weekly_spending::{
    UnmappedPolicy, WEEKLY_SPENDING_JOB, WeeklySpendingConfig, has_enabled_weekly_schedule,
    weekly_open_clock,
};
