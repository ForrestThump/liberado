//! ConfigBuilder for tests and programmatic assembly.

use std::path::PathBuf;

use liberado_common::{ModelProfile, ModelRole, Result};

use super::config::Config;
use super::policy::{Grant, ZonePolicy};
use super::topology::{CronSchedule, HookConfig, McpConfig};
use super::tuning::Tuning;

// ---------------------------------------------------------------------------
// ConfigBuilder — ergonomic programmatic construction for tests and wiring.
// ---------------------------------------------------------------------------

/// A builder for constructing [`Config`] values programmatically.
///
/// Start with [`Config::builder()`], chain setters, and finish with
/// [`build`](ConfigBuilder::build) which validates the assembled config.
///
/// # Example
///
/// ```rust
/// use liberado_config_loader::Config;
///
/// let cfg = Config::builder()
///     .vault_path("/home/test/vault")
///     .provider("deepseek")
///     .build()
///     .expect("valid config");
/// ```
#[derive(Debug, Clone, Default)]
pub struct ConfigBuilder {
    config: Config,
}

impl ConfigBuilder {
    // ── topology setters ────────────────────────────────────────────────────

    /// Set the vault path (required; validation will fail if empty).
    pub fn vault_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.topology.vault_path = path.into();
        self
    }

    /// Set the daemon socket path.
    pub fn daemon_socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.topology.daemon_socket = path.into();
        self
    }

    /// Set the inference provider name.
    pub fn provider(mut self, provider: impl Into<String>) -> Self {
        self.config.topology.provider = provider.into();
        self
    }

    /// Add a model profile.
    pub fn model(mut self, model: ModelProfile) -> Self {
        self.config.topology.models.push(model);
        self
    }

    /// Assign a model to a role (replaces any existing assignment for that role).
    pub fn model_role(mut self, role: ModelRole, name: impl Into<String>) -> Self {
        self.config.topology.model_roles.insert(role, name.into());
        self
    }

    /// Add an MCP server config.
    pub fn mcp(mut self, mcp: McpConfig) -> Self {
        self.config.topology.mcps.push(mcp);
        self
    }

    /// Add a hook component config.
    pub fn hook(mut self, hook: HookConfig) -> Self {
        self.config.topology.hooks.push(hook);
        self
    }

    /// Add a cron schedule.
    pub fn schedule(mut self, schedule: CronSchedule) -> Self {
        self.config.topology.schedules.push(schedule);
        self
    }

    // ── policy setters ──────────────────────────────────────────────────────

    /// Add a zone policy entry.
    pub fn zone(mut self, zone: ZonePolicy) -> Self {
        self.config.policy.zones.push(zone);
        self
    }

    /// Add a capability grant.
    pub fn grant(mut self, grant: Grant) -> Self {
        self.config.policy.grants.push(grant);
        self
    }

    /// Add a secret reference.
    pub fn secret_ref(mut self, secret: impl Into<String>) -> Self {
        self.config.policy.secret_refs.push(secret.into());
        self
    }

    // ── tuning setters (convenience for the most commonly-overridden fields) ─

    /// Override the tuning section wholesale.
    pub fn tuning(mut self, tuning: Tuning) -> Self {
        self.config.tuning = tuning;
        self
    }

    /// Set the schema version marker.
    pub fn schema_version(mut self, version: impl Into<String>) -> Self {
        self.config.tuning.schema_version = Some(version.into());
        self
    }

    // ── finish ──────────────────────────────────────────────────────────────

    /// Validate and return the constructed [`Config`].
    ///
    /// # Errors
    ///
    /// Delegates to [`Config::validate`]; returns the first validation error.
    pub fn build(self) -> Result<Config> {
        self.config.validate()?;
        Ok(self.config)
    }
}

#[cfg(test)]
mod tests {
    include!("builder_turn_budget_tests.rs");
    use super::*;
    use liberado_common::{
        Capability, Consequence, DEFAULT_POOL, Error, ModelProfile, ModelRole, ModelTier,
        WriteClass, Zone,
    };
    use std::str::FromStr;

    use crate::model::policy::Policy;
    use crate::model::topology::{
        McpGrant, McpTransport, PoolConfig, SessionProfile, Topology, empty_table,
    };

    #[test]
    fn capabilities_for_unions_matching_component_grants_and_dedups() {
        let policy = Policy {
            grants: vec![
                Grant {
                    component: "dispatcher".into(),
                    capabilities: vec![
                        Capability::Read(Zone::vault("tasks")),
                        Capability::Write(Zone::vault("tasks")),
                    ],
                },
                Grant {
                    component: "dispatcher".into(),
                    capabilities: vec![
                        // Overlaps with the first grant — the union must de-duplicate.
                        Capability::Read(Zone::vault("tasks")),
                        Capability::ExecuteMcp("memory-mcp".into()),
                    ],
                },
            ],
            ..Default::default()
        };

        let caps = policy.capabilities_for("dispatcher");
        assert!(caps.contains(&Capability::Read(Zone::vault("tasks"))));
        assert!(caps.contains(&Capability::Write(Zone::vault("tasks"))));
        assert!(caps.contains(&Capability::ExecuteMcp("memory-mcp".into())));
        // Read(tasks) appeared twice across grants but is held once.
        assert_eq!(caps.capabilities.len(), 3);
    }

    #[test]
    fn capabilities_for_excludes_grants_of_other_components() {
        let policy = Policy {
            grants: vec![
                Grant {
                    component: "main-agent".into(),
                    capabilities: vec![Capability::ExecuteMcp("weather-mcp".into())],
                },
                Grant {
                    component: "dispatcher".into(),
                    capabilities: vec![Capability::ExecuteMcp("rentcast-mcp".into())],
                },
            ],
            ..Default::default()
        };

        let main_agent = policy.capabilities_for("main-agent");
        assert!(main_agent.contains(&Capability::ExecuteMcp("weather-mcp".into())));
        assert!(
            !main_agent.contains(&Capability::ExecuteMcp("rentcast-mcp".into())),
            "a dispatcher-only grant must not leak into the main-agent's capability set"
        );

        let dispatcher = policy.capabilities_for("dispatcher");
        assert!(dispatcher.contains(&Capability::ExecuteMcp("rentcast-mcp".into())));
        assert!(!dispatcher.contains(&Capability::ExecuteMcp("weather-mcp".into())));
    }

    #[test]
    fn defaults_match_specced_values() {
        let t = Tuning::default();
        assert_eq!(t.dispatch.small_fanout, 3);
        assert_eq!(t.dispatch.clarify_threshold_read, 0.5);
        assert_eq!(t.dispatch.clarify_threshold_write, 0.7);
        assert_eq!(t.dispatch.max_concurrent_subagents, 2);
        assert_eq!(t.dispatch.detach_soft_timeout_secs, 20);
        assert_eq!(t.context.max_goals, 5);
        assert_eq!(t.context.decision_recency_days, 7);
        assert_eq!(t.concurrency.window_secs, 60);
        assert_eq!(t.concurrency.max_reaction_depth, 4);
        assert_eq!(t.concurrency.retry_max, 3);
        assert_eq!(t.capture.inbox_settle_window_secs, 900);
        assert_eq!(t.capture.ready_now_settle_secs, 120);
        assert!(t.maintenance.prune_requires_proposal);
        assert_eq!(t.telegram_approvals.getupdate_timeout_secs, 25);
        assert_eq!(t.telegram_approvals.poll_retry_backoff_secs, 10);
        assert_eq!(t.telegram_approvals.revise_temperature, 0.0);
        assert!(t.coder.is_none(), "no [tuning.coder] section by default");
        assert!(t.mcp_pooling.enabled, "MCP pooling defaults on");
        assert_eq!(t.mcp_pooling.idle_ttl_secs, 300);
        assert_eq!(t.mcp_pooling.max_in_flight_per_name, 4);
        assert_eq!(t.mcp_pooling.connect_wait_secs, 60);
    }

    // Typed `[tuning.coder]` parsing/validation tests moved to `liberado_coder_core::tuning`
    // with the `CoderTuning` type itself. What config-loader owns now is only raw passthrough:
    #[test]
    fn coder_section_is_carried_as_an_opaque_value() {
        let toml = r#"
[topology]
vault_path = "/vault"

[tuning.coder]
backend = "liberado-loop"
trace_dir = "traces"

[tuning.coder.coder]
model = "deepseek/deepseek-v4-pro"
prompt_path = "prompts/custom-coder.md"
max_turns = 44
"#;
        let cfg = Config::from_str(toml).expect("opaque coder section must not fail load");

        let coder = cfg.tuning.coder.as_ref().expect("section present");
        assert_eq!(
            coder.get("trace_dir").and_then(|v| v.as_str()),
            Some("traces")
        );
        assert_eq!(
            coder
                .get("coder")
                .and_then(|c| c.get("max_turns"))
                .and_then(|v| v.as_integer()),
            Some(44)
        );
    }

    #[test]
    fn telegram_approvals_getupdate_timeout_must_be_within_telegrams_own_cap() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.tuning.telegram_approvals.getupdate_timeout_secs = 51;
        assert!(cfg.validate().is_err());
        cfg.tuning.telegram_approvals.getupdate_timeout_secs = 0;
        assert!(cfg.validate().is_err());
        cfg.tuning.telegram_approvals.getupdate_timeout_secs = 25;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn empty_config_needs_a_vault_path() {
        let cfg = Config::default();
        assert!(cfg.validate().is_err(), "empty config must fail validation");
    }

    #[test]
    fn blank_schedule_fields_fail_validation() {
        let base = || {
            let mut cfg = Config::default();
            cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
            cfg
        };

        let mut cfg = base();
        cfg.tuning.capture.ambient_sweep_schedule = "  ".to_string();
        assert!(cfg.validate().is_err(), "blank ambient_sweep_schedule");

        let mut cfg = base();
        cfg.tuning.maintenance.git_commit_schedule = String::new();
        assert!(cfg.validate().is_err(), "empty git_commit_schedule");

        let mut cfg = base();
        cfg.tuning.maintenance.maintenance_schedule = String::new();
        assert!(cfg.validate().is_err(), "empty maintenance_schedule");

        assert!(base().validate().is_ok(), "defaults must still pass");
    }

    #[test]
    fn minimal_valid_config_passes() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn duplicate_provider_names_fail_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.providers = vec![provider_profile("deepseek"), provider_profile("deepseek")];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn topology_provider_must_match_a_declared_providers_entry() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.provider = "not-declared-anywhere".into();
        assert!(cfg.validate().is_err());
    }

    // Load and validation tests for `[providers.fallback]` live in `builder_fallback_tests.rs`.

    #[test]
    fn a_brand_new_provider_declared_purely_via_config_validates_and_is_selectable() {
        // The actual goal of this feature: a backend this system has never shipped with (no Rust
        // wrapper, no dedicated crate) becomes usable by adding one `ProviderProfile` entry and
        // pointing `topology.provider` at it — no code change.
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.providers.push(provider_profile("groq"));
        cfg.topology.provider = "groq".into();
        assert!(cfg.validate().is_ok());
        assert!(
            cfg.topology
                .providers
                .iter()
                .any(|p| p.name == "groq" && p.base_url == "https://groq.example.com")
        );
    }

    #[test]
    fn default_providers_seed_deepseek_and_openrouter() {
        let cfg = Config::default();
        let names: Vec<&str> = cfg
            .topology
            .providers
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, vec!["deepseek", "openrouter"]);
        assert_eq!(cfg.topology.provider, "deepseek");
    }

    #[test]
    fn default_timezone_is_america_chicago_and_resolves() {
        let cfg = Config::default();
        assert_eq!(cfg.topology.timezone, "America/Chicago");
        assert_eq!(
            cfg.topology.user_timezone().unwrap().iana_name(),
            "America/Chicago"
        );
    }

    #[test]
    fn invalid_timezone_fails_validate() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.timezone = "Not/ARealZone".into();
        let err = cfg.validate().unwrap_err().to_string();
        assert!(
            err.contains("topology.timezone"),
            "expected timezone validation error, got {err}"
        );
    }

    fn cron_schedule(name: &str, cron_expr: &str) -> CronSchedule {
        CronSchedule {
            name: name.into(),
            enabled: true,
            cron_expr: cron_expr.into(),
            goal: "do something".into(),
            pool: None,
            profile: None,
            deliver: None,
            max_turns: None,
            job: None,
            habit_text: None,
            task_limit: None,
            capture_path: None,
            git_remote: None,
            git_branch: None,
            git_user_name: None,
            git_user_email: None,
            run_on_start: None,
            direct: None,
            catch_up: None,
            days: Vec::new(),
            at: None,
            timezone: None,
        }
    }

    #[test]
    fn a_valid_schedule_passes_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.schedules = vec![cron_schedule("nightly", "0 0 9 * * * *")];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_malformed_cron_expression_fails_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.schedules = vec![cron_schedule("nightly", "not a cron expr")];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn duplicate_schedule_names_fail_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.schedules = vec![
            cron_schedule("nightly", "0 0 9 * * * *"),
            cron_schedule("nightly", "0 0 12 * * * *"),
        ];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn an_unknown_job_kind_fails_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        let mut schedule = cron_schedule("snap", "0 0 9 * * * *");
        schedule.job = Some("shell".into());
        cfg.topology.schedules = vec![schedule];
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("job"), "{err}");
    }

    #[test]
    fn habit_ping_requires_text_and_a_snapshot_may_omit_a_goal() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        let mut habit = cron_schedule("plan", "0 0 12 * * * *");
        habit.job = Some("habit-ping".into());
        habit.goal.clear();
        cfg.topology.schedules = vec![habit];
        assert!(cfg.validate().is_err());

        let mut snap = cron_schedule("snap", "0 15 8 * * * *");
        snap.job = Some("git-snapshot".into());
        snap.goal.clear();
        cfg.topology.schedules = vec![snap];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn habit_ping_with_text_passes() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        let mut habit = cron_schedule("plan", "0 0 12 * * * *");
        habit.job = Some("habit-ping".into());
        habit.habit_text = Some("Write tonight's journal.".into());
        cfg.topology.schedules = vec![habit];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn task_ping_passes_with_no_extra_fields() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        let mut schedule = cron_schedule("tasks", "0 55 11 * * * *");
        schedule.job = Some("task-ping".into());
        cfg.topology.schedules = vec![schedule];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn inbox_if_present_requires_a_goal() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        let mut schedule = cron_schedule("inbox", "0 0 * * * * *");
        schedule.job = Some("inbox-if-present".into());
        schedule.goal.clear();
        cfg.topology.schedules = vec![schedule];
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("inbox-if-present requires goal"), "{err}");
    }

    #[test]
    fn inbox_if_present_with_goal_passes() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        let mut schedule = cron_schedule("inbox", "0 0 * * * * *");
        schedule.job = Some("inbox-if-present".into());
        // goal is the default non-empty from cron_schedule()
        cfg.topology.schedules = vec![schedule];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_schedule_without_a_job_uses_goal_validation() {
        // No job field — the schedule is a prose goal and goes through the
        // existing path. Validate that the absence of `job` doesn't trip the
        // job-kind gate.
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.schedules = vec![cron_schedule("nightly", "0 0 9 * * * *")];
        assert!(cfg.validate().is_ok());
    }

    // ── Session profiles (session-focus S6) ──────────────────────────────────

    fn profile(name: &str, domain: &str, component: Option<&str>) -> SessionProfile {
        SessionProfile {
            name: name.into(),
            enabled: true,
            domain: Some(domain.into()),
            component: component.map(Into::into),
            max_idle_secs: None,
            overrides: empty_table(),
            ..SessionProfile::empty(name)
        }
    }

    /// A config with a narrow `research` hat and a normal `life` grant — the S6 worked example.
    fn config_with_profiles() -> Config {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.policy.grants = vec![
            Grant {
                component: "life".into(),
                capabilities: vec![
                    Capability::Write(Zone::vault("tasks")),
                    Capability::AskHuman,
                ],
            },
            Grant {
                component: "research".into(),
                capabilities: vec![Capability::Read(Zone::vault("tasks"))],
            },
        ];
        cfg.topology.session_profiles = vec![profile("research", "life", Some("research"))];
        cfg
    }

    #[test]
    fn a_profile_resolves_to_its_pack_and_its_own_narrower_grant() {
        let cfg = config_with_profiles();
        let resolved = cfg
            .resolve_session_profile(Some("research"), "coding")
            .expect("an enabled profile resolves");
        let caps = &resolved.capabilities;

        // The profile picks the pack — the caller's fallback domain is overridden.
        assert_eq!(resolved.domain.as_deref(), Some("life"));
        // ...and it holds strictly less than the default `life` grant: read-only, and crucially it
        // cannot interrupt a human.
        assert!(caps.contains(&Capability::Read(Zone::vault("tasks"))));
        assert!(!caps.contains(&Capability::Write(Zone::vault("tasks"))));
        assert!(
            !caps.grants_ask_human(),
            "the research hat must not be able to interrupt a human"
        );
    }

    #[test]
    fn no_profile_falls_back_to_the_grant_keyed_by_the_domain() {
        let cfg = config_with_profiles();
        let resolved = cfg
            .resolve_session_profile(None, "life")
            .expect("no profile is the documented domain-fallback path, not an error");
        let caps = &resolved.capabilities;
        assert_eq!(resolved.domain.as_deref(), Some("life"));
        assert!(caps.grants_ask_human(), "an attended life session may ask");
        assert!(caps.contains(&Capability::Write(Zone::vault("tasks"))));
    }

    #[test]
    fn an_unknown_profile_name_is_refused_rather_than_downgraded_to_the_domain_grant() {
        let cfg = config_with_profiles();
        let err = cfg
            .resolve_session_profile(Some("nonexistent"), "life")
            .expect_err("a named profile that resolves to nothing must fail closed");
        assert!(
            err.to_string().contains("nonexistent"),
            "the error must name the offending profile, got: {err}"
        );
        // The hazard this guards: silently returning the *domain's* grant would run the session
        // with authority the caller never asked for, on nothing worse than a typo.
        assert!(
            !cfg.policy.capabilities_for("life").capabilities.is_empty(),
            "precondition: the domain grant is non-empty, so a fallback would have widened"
        );
    }

    #[test]
    fn a_domain_with_no_grant_at_all_resolves_to_zero_authority() {
        let cfg = config_with_profiles();
        let caps = cfg
            .resolve_session_profile(None, "coding")
            .expect("no profile falls back to the domain, even when that domain has no grant")
            .capabilities;
        assert!(
            caps.capabilities.is_empty(),
            "fail safe: no grant, no authority"
        );
        assert!(!caps.grants_ask_human());
    }

    #[test]
    fn a_profile_whose_component_names_no_grant_fails_validation() {
        // Silently running with zero authority is the *safe* outcome but almost always a typo, so
        // it fails fast rather than leaving the user wondering why their hat can do nothing.
        let mut cfg = config_with_profiles();
        cfg.topology.session_profiles = vec![profile("research", "life", Some("typoed"))];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn duplicate_profile_names_fail_validation() {
        let mut cfg = config_with_profiles();
        cfg.topology
            .session_profiles
            .push(profile("research", "life", Some("research")));
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn a_profile_component_defaults_to_its_name() {
        let p = profile("research", "life", None);
        assert_eq!(p.component_key(), "research");
    }

    fn hook_config(name: &str) -> HookConfig {
        HookConfig {
            name: name.into(),
            enabled: true,
            secret_ref: format!("{}_SECRET", name.to_uppercase()),
            goal: "do something".into(),
            pool: None,
            profile: None,
        }
    }

    #[test]
    fn a_valid_hook_passes_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.hooks = vec![hook_config("nightly-backup")];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn duplicate_hook_names_fail_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.hooks = vec![hook_config("nightly-backup"), hook_config("nightly-backup")];
        assert!(cfg.validate().is_err());
    }

    /// Helper to test schedule pool validation with a given pool setup.
    /// `pools` — optional list of declared pool names; `schedule_pool` — the pool the schedule targets;
    /// `should_pass` — whether validation should succeed.
    fn assert_schedule_pool_validation(
        pools: Option<Vec<&str>>,
        schedule_pool: &str,
        should_pass: bool,
    ) {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        if let Some(pool_names) = pools {
            cfg.topology.pools = pool_names
                .into_iter()
                .map(|name| PoolConfig {
                    name: name.into(),
                    enabled: true,
                })
                .collect();
        }
        let mut schedule = cron_schedule("nightly", "0 0 9 * * * *");
        schedule.pool = Some(schedule_pool.to_string());
        cfg.topology.schedules = vec![schedule];
        let result = cfg.validate();
        if should_pass {
            assert!(
                result.is_ok(),
                "expected validation to pass, got: {result:?}"
            );
        } else {
            assert!(
                result.is_err(),
                "expected validation to fail, got: {result:?}"
            );
        }
    }

    #[test]
    fn schedule_targeting_implicit_default_pool_passes_with_no_pools_declared() {
        assert_schedule_pool_validation(None, DEFAULT_POOL, true);
    }

    #[test]
    fn schedule_targeting_declared_pool_passes_validation() {
        assert_schedule_pool_validation(Some(vec!["restricted"]), "restricted", true);
    }

    #[test]
    fn schedule_targeting_undeclared_pool_fails_validation() {
        assert_schedule_pool_validation(None, "nonexistent", false);
    }

    #[test]
    fn a_schedule_naming_enabled_session_profile_passes_validation() {
        let mut cfg = config_with_profiles();
        let mut schedule = cron_schedule("morning", "0 0 9 * * * *");
        schedule.profile = Some("research".into());
        cfg.topology.schedules = vec![schedule];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_hook_naming_enabled_session_profile_passes_validation() {
        let mut cfg = config_with_profiles();
        let mut hook = hook_config("probe");
        hook.profile = Some("research".into());
        cfg.topology.hooks = vec![hook];
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn a_hook_naming_unknown_session_profile_fails_validation() {
        let mut cfg = config_with_profiles();
        let mut hook = hook_config("probe");
        hook.profile = Some("typo-not-a-profile".into());
        cfg.topology.hooks = vec![hook];
        let err = cfg.validate().expect_err("unknown profile must fail");
        assert!(
            err.to_string().contains("profile") && err.to_string().contains("typo-not-a-profile"),
            "error should name the bad profile: {err}"
        );
    }

    #[test]
    fn a_schedule_naming_unknown_session_profile_fails_validation() {
        let mut cfg = config_with_profiles();
        let mut schedule = cron_schedule("morning", "0 0 9 * * * *");
        schedule.profile = Some("typo-not-a-profile".into());
        cfg.topology.schedules = vec![schedule];
        let err = cfg.validate().expect_err("unknown profile must fail");
        assert!(
            err.to_string().contains("profile"),
            "error should mention profile: {err}"
        );
    }

    #[test]
    fn a_schedule_naming_disabled_session_profile_fails_validation() {
        let mut cfg = config_with_profiles();
        cfg.topology.session_profiles[0].enabled = false;
        let mut schedule = cron_schedule("morning", "0 0 9 * * * *");
        schedule.profile = Some("research".into());
        cfg.topology.schedules = vec![schedule];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn a_hook_targeting_a_disabled_pool_fails_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.pools = vec![PoolConfig {
            name: "restricted".into(),
            enabled: false,
        }];
        let mut hook = hook_config("nightly-backup");
        hook.pool = Some("restricted".to_string());
        cfg.topology.hooks = vec![hook];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn duplicate_pool_names_fail_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.pools = vec![
            PoolConfig {
                name: "restricted".into(),
                enabled: true,
            },
            PoolConfig {
                name: "restricted".into(),
                enabled: true,
            },
        ];
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn mcp_transport_both_variants_deserialize_from_toml() {
        // Stdio + Http must each round-trip through a TOML `[[mcps]]` inline table — the runtime
        // builds connectors directly off this, so the representation has to load from real config.
        let toml = r#"
[[mcps]]
name = "tasks-mcp"
description = "create and complete tasks"
consequence = "reversible"
transport = { kind = "stdio", command = "npx", args = ["-y", "@scope/tasks"] }

[[mcps]]
name = "wiki-mcp"
description = "query external docs"
consequence = "read_only"
transport = { kind = "http", url = "https://mcp.deepwiki.com/mcp" }
"#;
        let topology: Topology = toml::from_str(toml).expect("transport variants must deserialize");
        assert_eq!(topology.mcps.len(), 2);
        match &topology.mcps[0].transport {
            McpTransport::Stdio { command, args } => {
                assert_eq!(command, "npx");
                assert_eq!(args, &["-y", "@scope/tasks"]);
            }
            other => panic!("expected stdio, got {other:?}"),
        }
        match &topology.mcps[1].transport {
            McpTransport::Http { url } => assert_eq!(url, "https://mcp.deepwiki.com/mcp"),
            other => panic!("expected http, got {other:?}"),
        }
    }

    #[test]
    fn docker_transport_with_only_image_deserializes_with_defaults() {
        let toml = r#"
[[mcps]]
name = "tasks-mcp-docker"
description = "tasks-mcp in a container"
consequence = "reversible"
transport = { kind = "docker", image = "liberado-tasks-mcp:latest" }
"#;
        let topology: Topology = toml::from_str(toml).expect("docker transport must deserialize");
        match &topology.mcps[0].transport {
            McpTransport::Docker {
                image,
                command,
                args,
                volumes,
                env,
            } => {
                assert_eq!(image, "liberado-tasks-mcp:latest");
                assert_eq!(command, &None);
                assert!(args.is_empty());
                assert!(volumes.is_empty());
                assert!(env.is_empty());
            }
            other => panic!("expected docker, got {other:?}"),
        }
    }

    #[test]
    fn docker_transport_with_all_fields_deserializes() {
        let toml = r#"
[[mcps]]
name = "tasks-mcp-docker"
description = "tasks-mcp in a container"
consequence = "reversible"
transport = { kind = "docker", image = "liberado-tasks-mcp:latest", command = "npx", args = ["-y", "@scope/tasks"], volumes = ["/home/shiloh/vault:/vault:ro"], env = ["API_KEY"] }
"#;
        let topology: Topology = toml::from_str(toml).expect("docker transport must deserialize");
        match &topology.mcps[0].transport {
            McpTransport::Docker {
                image,
                command,
                args,
                volumes,
                env,
            } => {
                assert_eq!(image, "liberado-tasks-mcp:latest");
                assert_eq!(command.as_deref(), Some("npx"));
                assert_eq!(args, &["-y", "@scope/tasks"]);
                assert_eq!(volumes, &["/home/shiloh/vault:/vault:ro"]);
                assert_eq!(env, &["API_KEY"]);
            }
            other => panic!("expected docker, got {other:?}"),
        }
    }

    #[test]
    fn docker_transport_with_blank_image_fails_validation() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/shiloh/vault");
        cfg.topology.mcps = vec![McpConfig {
            name: "broken-docker-mcp".into(),
            enabled: true,
            description: "should fail validation".into(),
            consequence: Consequence::Reversible,
            transport: McpTransport::Docker {
                image: "   ".to_string(),
                command: None,
                args: Vec::new(),
                volumes: Vec::new(),
                env: Vec::new(),
            },
            default_zone: None,
            tools: Vec::new(),
            zone_from_arg: None,
            write_tools: Vec::new(),
            read_tools: Vec::new(),
            vault_wide_writes: Vec::new(),
            write_path_args: std::collections::BTreeMap::new(),
            admin_tools: Vec::new(),
            writes_vault: Some(false),
        }];
        let err = cfg
            .validate()
            .expect_err("blank image must fail validation");
        assert!(
            err.to_string().contains("broken-docker-mcp"),
            "error should name the offending MCP: {err}"
        );
    }

    #[test]
    fn rejects_model_that_misses_role_floor() {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/vault");
        cfg.topology.models.push(ModelProfile {
            name: "text-only".into(),
            tool_calling: false,
            structured_output: false,
            context_window: 8000,
            tier: ModelTier::ControlPlane,
            cost: None,
            prices: Default::default(),
        });
        cfg.topology
            .model_roles
            .insert(ModelRole::Dispatcher, "text-only".into());

        assert!(matches!(
            cfg.validate(),
            Err(Error::ModelCapabilityFloor { .. })
        ));
    }

    // ── Config::from_str tests ──────────────────────────────────────────────

    #[test]
    fn from_str_parses_valid_toml() {
        let toml = r#"
[topology]
vault_path = "/home/test/vault"
provider = "deepseek"

[[topology.mcps]]
name = "my-mcp"
description = "a test MCP"
consequence = "read_only"
transport = { kind = "stdio", command = "echo", args = ["hello"] }
"#;
        let cfg = Config::from_str(toml).expect("valid TOML should parse");
        assert_eq!(cfg.topology.vault_path, PathBuf::from("/home/test/vault"));
        assert_eq!(cfg.topology.provider, "deepseek");
        assert_eq!(cfg.topology.mcps.len(), 1);
        assert_eq!(cfg.topology.mcps[0].name, "my-mcp");

        // Fields not in the TOML keep their defaults
        assert_eq!(cfg.tuning.dispatch.small_fanout, 3);
        assert!(cfg.policy.zones.is_empty());
    }

    #[test]
    fn from_str_accepts_empty_toml_as_defaults() {
        let cfg = Config::from_str("");
        // All defaults → validation fails because vault_path is empty
        assert!(cfg.is_err(), "empty TOML should parse but fail validation");
        let msg = cfg.unwrap_err().to_string();
        assert!(msg.contains("vault_path"), "got: {msg}");
    }

    #[test]
    fn from_str_rejects_malformed_toml() {
        let err = Config::from_str("not valid toml {{{").unwrap_err();
        assert!(
            matches!(err, Error::Config(_)),
            "expected Config error, got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("parse error"), "got: {msg}");
    }

    #[test]
    fn from_str_rejects_config_with_missing_vault_path() {
        let toml = r#"
[topology]
provider = "deepseek"
"#;
        let err = Config::from_str(toml).unwrap_err();
        assert!(
            matches!(err, Error::Config(_)),
            "expected Config error, got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("vault_path"), "got: {msg}");
    }

    #[test]
    fn from_str_overrides_tuning_defaults() {
        let toml = r#"
[topology]
vault_path = "/vault"

[tuning.dispatch]
small_fanout = 10
clarify_threshold_read = 0.8
"#;
        let cfg = Config::from_str(toml).expect("valid TOML");
        assert_eq!(cfg.tuning.dispatch.small_fanout, 10);
        assert_eq!(cfg.tuning.dispatch.clarify_threshold_read, 0.8);
        // Unset tuning fields keep defaults
        assert_eq!(cfg.tuning.dispatch.clarify_threshold_write, 0.7);
        assert_eq!(cfg.tuning.context.max_goals, 5);
    }

    // ── ConfigBuilder tests ─────────────────────────────────────────────────

    #[test]
    fn builder_minimal_valid_config() {
        let cfg = Config::builder()
            .vault_path("/home/test/vault")
            .build()
            .expect("minimal config should validate");
        assert_eq!(cfg.topology.vault_path, PathBuf::from("/home/test/vault"));
        assert_eq!(cfg.topology.provider, "deepseek"); // default
    }

    #[test]
    fn builder_sets_topology_fields() {
        let cfg = Config::builder()
            .vault_path("/vault")
            .daemon_socket("/tmp/test.sock")
            .provider("deepseek")
            .build()
            .expect("valid config");
        assert_eq!(cfg.topology.daemon_socket, PathBuf::from("/tmp/test.sock"));
        assert_eq!(cfg.topology.provider, "deepseek");
    }

    #[test]
    fn builder_adds_models_and_roles() {
        let cfg = Config::builder()
            .vault_path("/vault")
            .model(ModelProfile {
                name: "my-model".into(),
                tool_calling: true,
                structured_output: true,
                context_window: 16000,
                tier: ModelTier::ControlPlane,
                cost: None,
                prices: Default::default(),
            })
            .model_role(ModelRole::Dispatcher, "my-model")
            .build()
            .expect("model profile and role should validate");
        assert_eq!(cfg.topology.models.len(), 1);
        assert_eq!(cfg.topology.models[0].name, "my-model");
        assert_eq!(
            cfg.topology.model_roles.get(&ModelRole::Dispatcher),
            Some(&"my-model".to_string())
        );
    }

    #[test]
    fn builder_adds_mcp_and_hook() {
        let cfg = Config::builder()
            .vault_path("/vault")
            .mcp(McpConfig {
                name: "mcp1".into(),
                enabled: true,
                description: "test MCP".into(),
                consequence: Consequence::Reversible,
                transport: McpTransport::Stdio {
                    command: "npx".into(),
                    args: vec!["-y".into(), "@scope/mcp".into()],
                },
                default_zone: None,
                tools: Vec::new(),
                zone_from_arg: None,
                write_tools: Vec::new(),
                read_tools: Vec::new(),
                vault_wide_writes: Vec::new(),
                write_path_args: std::collections::BTreeMap::new(),
                admin_tools: Vec::new(),
                writes_vault: Some(false),
            })
            .hook(HookConfig {
                name: "hook1".into(),
                enabled: true,
                secret_ref: "HOOK1_SECRET".into(),
                goal: "do something".into(),
                pool: None,
                profile: None,
            })
            .build()
            .expect("valid config");
        assert_eq!(cfg.topology.mcps.len(), 1);
        assert_eq!(cfg.topology.hooks.len(), 1);
        assert_eq!(cfg.topology.mcps[0].name, "mcp1");
        assert_eq!(cfg.topology.hooks[0].name, "hook1");
    }

    #[test]
    fn builder_adds_policy_items() {
        let cfg = Config::builder()
            .vault_path("/vault")
            .zone(ZonePolicy {
                zone: "tasks".into(),
                write_class: WriteClass::AgentWritable,
            })
            .grant(Grant {
                component: "agent".into(),
                capabilities: vec![
                    Capability::Read(Zone::vault("tasks")),
                    Capability::Write(Zone::vault("tasks")),
                ],
            })
            .secret_ref("MY_SECRET")
            .build()
            .expect("valid config");
        assert_eq!(cfg.policy.zones.len(), 1);
        assert_eq!(cfg.policy.grants.len(), 1);
        assert_eq!(cfg.policy.secret_refs, vec!["MY_SECRET"]);
    }

    #[test]
    fn builder_rejects_missing_vault_path() {
        let err = Config::builder().build().unwrap_err();
        assert!(
            matches!(err, Error::Config(_)),
            "expected Config error, got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("vault_path"), "got: {msg}");
    }

    #[test]
    fn builder_tuning_override() {
        let cfg = Config::builder()
            .vault_path("/vault")
            .schema_version("2.0")
            .build()
            .expect("valid config");
        assert_eq!(cfg.tuning.schema_version, Some("2.0".to_string()));
    }

    #[test]
    fn builder_tuning_wholesale() {
        let mut tuning = Tuning::default();
        tuning.dispatch.small_fanout = 99;

        let cfg = Config::builder()
            .vault_path("/vault")
            .tuning(tuning)
            .build()
            .expect("valid config");
        assert_eq!(cfg.tuning.dispatch.small_fanout, 99);
    }

    /// A config that already passes the *other* validations, so a profile test's assertion is about
    /// the profile and not about `vault_path`.
    fn validatable() -> Config {
        let mut cfg = Config::default();
        cfg.topology.vault_path = PathBuf::from("/home/test/vault");
        cfg
    }

    /// A minimal enabled MCP entry — profiles validate their `mcps` against `topology.mcps`, so a
    /// test declaring a profile has to declare the servers it names.
    fn mcp(name: &str) -> McpConfig {
        McpConfig {
            name: name.into(),
            enabled: true,
            description: "test".into(),
            consequence: Consequence::ReadOnly,
            transport: McpTransport::Stdio {
                command: "true".into(),
                args: Vec::new(),
            },
            default_zone: None,
            tools: Vec::new(),
            zone_from_arg: None,
            write_tools: Vec::new(),
            read_tools: Vec::new(),
            vault_wide_writes: Vec::new(),
            write_path_args: std::collections::BTreeMap::new(),
            admin_tools: Vec::new(),
            writes_vault: Some(false),
        }
    }

    // == Self-declaring chat profiles (session profiles, step 3) =============================

    /// The `basic-chat` profile from the plan, parsed from the TOML an operator actually writes.
    ///
    /// Written as a string rather than built with struct literals on purpose: the thing under test
    /// is the *config surface* -- that a bare string means the whole server, a table means named
    /// tools, and zones are named plainly. A struct literal would prove none of that.
    fn basic_chat_toml() -> &'static str {
        r#"
        name        = "basic-chat"
        description = "Quick answers. Web, search, read-only notes. No dispatch."
        delegation  = false
        model       = "deepseek/deepseek-v4-flash"
        prompt_append = "Answer directly and briefly."
        read  = ["Work", "Life"]
        write = []
        mcps  = [
          "liberado-search-orchestrator-mcp",
          { name = "turbovault", tools = ["read_note", "search_notes"] },
        ]
        "#
    }

    #[test]
    fn a_chat_profile_parses_and_expands_to_the_capabilities_it_names() {
        let profile: SessionProfile =
            toml::from_str(basic_chat_toml()).expect("the documented shape must parse");

        assert_eq!(profile.delegation, Some(false));
        assert_eq!(profile.model.as_deref(), Some("deepseek/deepseek-v4-flash"));
        assert!(profile.domain.is_none(), "a chat profile names no pack");
        assert!(profile.declares_authority());

        let caps = profile.declared_capabilities();
        // A bare string is the whole server...
        assert!(caps.grants_tool("liberado-search-orchestrator-mcp:anything"));
        // ...a table is exactly the named tools.
        assert!(caps.grants_tool("turbovault:read_note"));
        assert!(caps.grants_tool("turbovault:search_notes"));
        assert!(
            !caps.grants_tool("turbovault:write_note"),
            "the whole point: turbovault is granted in part, not whole"
        );
        // Zones expand to vault zones, and an empty `write` grants none.
        assert!(caps.contains(&Capability::Read(Zone::vault("Work"))));
        assert!(caps.contains(&Capability::Read(Zone::vault("Life"))));
        assert!(
            !caps
                .capabilities
                .iter()
                .any(|c| matches!(c, Capability::Write(_))),
            "`write = []` must mean no write authority, not 'unspecified'"
        );
    }

    /// The ceiling is what keeps `policy.toml` authoritative once profiles can declare their own
    /// tools. A profile may narrow within it and may not step outside it.
    #[test]
    fn a_ceiling_bounds_what_a_profile_can_declare() {
        let mut cfg = Config::default();
        cfg.policy.grants.push(Grant {
            component: "chat-profiles".into(),
            capabilities: vec![
                Capability::ExecuteMcp("turbovault".into()),
                Capability::Read(Zone::vault("Work")),
            ],
        });

        let mut profile = SessionProfile::empty("bounded");
        profile.ceiling = Some("chat-profiles".into());
        profile.read = vec!["Work".into()];
        profile.mcps = vec![
            McpGrant::Whole("turbovault".into()),
            McpGrant::Whole("email-mcp".into()),
        ];
        cfg.topology.session_profiles = vec![profile];

        let caps = cfg
            .resolve_session_profile(Some("bounded"), "life")
            .expect("resolves")
            .capabilities;

        assert!(
            caps.grants_tool("turbovault:read_note"),
            "inside the ceiling"
        );
        assert!(
            !caps.grants_mcp("email-mcp"),
            "outside the ceiling: declaring it must not grant it"
        );
        assert!(caps.contains(&Capability::Read(Zone::vault("Work"))));
    }

    /// The case per-tool grants exist for, and the one that made step 1's subsumption work
    /// necessary: the ceiling grants a whole server, the profile takes one of its tools.
    #[test]
    fn a_profile_may_narrow_a_whole_server_ceiling_to_named_tools() {
        let mut cfg = Config::default();
        cfg.policy.grants.push(Grant {
            component: "chat-profiles".into(),
            capabilities: vec![Capability::ExecuteMcp("turbovault".into())],
        });

        let mut profile = SessionProfile::empty("narrow");
        profile.ceiling = Some("chat-profiles".into());
        profile.mcps = vec![McpGrant::Narrowed {
            name: "turbovault".into(),
            tools: vec!["read_note".into()],
        }];
        cfg.topology.session_profiles = vec![profile];

        let caps = cfg
            .resolve_session_profile(Some("narrow"), "life")
            .expect("resolves")
            .capabilities;

        assert!(caps.grants_tool("turbovault:read_note"));
        assert!(
            !caps.grants_tool("turbovault:write_note"),
            "narrowing a server-wide ceiling to one tool must yield one tool, not the server"
        );
    }

    /// Backward compatibility: the original two-file shape (`component` -> a policy grant) still
    /// resolves exactly as it did. The live `research` profile uses it.
    #[test]
    fn a_component_profile_still_borrows_its_grant_wholesale() {
        let cfg = config_with_profiles();
        let resolved = cfg
            .resolve_session_profile(Some("research"), "coding")
            .expect("resolves");
        assert!(!cfg.topology.session_profiles[0].declares_authority());
        assert_eq!(
            resolved.capabilities,
            cfg.policy.capabilities_for("research"),
            "a profile that declares nothing must be exactly its component's grant"
        );
    }

    #[test]
    fn declaring_authority_and_a_component_at_once_is_refused() {
        let mut cfg = validatable();
        cfg.topology.mcps.push(mcp("turbovault"));
        cfg.policy.grants.push(Grant {
            component: "somewhere".into(),
            capabilities: vec![Capability::ExecuteMcp("turbovault".into())],
        });
        let mut profile = SessionProfile::empty("confused");
        profile.component = Some("somewhere".into());
        profile.mcps = vec![McpGrant::Whole("turbovault".into())];
        cfg.topology.session_profiles = vec![profile];

        let err = cfg
            .validate()
            .expect_err("two sources for one answer must not load");
        assert!(err.to_string().contains("pick one"), "got: {err}");
    }

    /// A ceiling naming no grant narrows everything to nothing -- a profile that silently grants no
    /// tools. Caught at load rather than discovered by an agent that can suddenly do nothing.
    #[test]
    fn a_ceiling_naming_no_grant_is_refused() {
        let mut cfg = validatable();
        cfg.topology.mcps.push(mcp("turbovault"));
        let mut profile = SessionProfile::empty("dangling");
        profile.ceiling = Some("nope".into());
        profile.mcps = vec![McpGrant::Whole("turbovault".into())];
        cfg.topology.session_profiles = vec![profile];

        let err = cfg
            .validate()
            .expect_err("a dangling ceiling must not load");
        assert!(err.to_string().contains("narrow to nothing"), "got: {err}");
    }

    #[test]
    fn a_profile_naming_an_unknown_mcp_is_refused() {
        let mut cfg = validatable();
        let mut profile = SessionProfile::empty("typo");
        profile.mcps = vec![McpGrant::Whole("turbovualt".into())];
        cfg.topology.session_profiles = vec![profile];

        let err = cfg.validate().expect_err("an unknown MCP must not load");
        assert!(err.to_string().contains("turbovualt"), "got: {err}");
    }

    /// `{ name = "x", tools = [] }` grants nothing while looking like it grants something.
    #[test]
    fn a_narrowed_entry_with_no_tools_is_refused() {
        let mut cfg = validatable();
        cfg.topology.mcps.push(mcp("turbovault"));
        let mut profile = SessionProfile::empty("empty-tools");
        profile.mcps = vec![McpGrant::Narrowed {
            name: "turbovault".into(),
            tools: Vec::new(),
        }];
        cfg.topology.session_profiles = vec![profile];

        let err = cfg
            .validate()
            .expect_err("an empty tool list must not load");
        assert!(err.to_string().contains("lists no"), "got: {err}");
    }

    #[test]
    fn a_chat_profile_needs_no_domain_but_a_blank_one_is_refused() {
        let mut cfg = validatable();
        cfg.topology.mcps.push(mcp("turbovault"));
        let mut ok = SessionProfile::empty("chat-only");
        ok.mcps = vec![McpGrant::Whole("turbovault".into())];
        cfg.topology.session_profiles = vec![ok];
        assert!(cfg.validate().is_ok(), "a chat profile may omit `domain`");

        cfg.topology.session_profiles[0].domain = Some("   ".into());
        let err = cfg
            .validate()
            .expect_err("present-but-blank reads as an unfinished edit");
        assert!(err.to_string().contains("omit the key"), "got: {err}");
    }

    /// The upper boundary is `> 50`; exactly 50 must be accepted.
    #[test]
    fn timeout_at_50_is_valid() {
        let mut cfg = validatable();
        cfg.tuning.telegram_approvals.getupdate_timeout_secs = 50;
        assert!(
            cfg.validate().is_ok(),
            "50 is within the valid range (1-50)"
        );
    }

    /// declares_authority uses `||` — a profile with only `read` set should still declare authority.
    /// With `&&` it would be false.
    #[test]
    fn read_only_declares_authority() {
        let mut profile = SessionProfile::empty("read-only");
        profile.read = vec!["Work".into()];
        assert!(profile.declares_authority());

        let mut profile = SessionProfile::empty("write-only");
        profile.write = vec!["Work".into()];
        assert!(profile.declares_authority());
    }

    #[test]
    fn write_class_returns_declared_value() {
        let policy = Policy {
            zones: vec![ZonePolicy {
                zone: "Work".into(),
                write_class: WriteClass::AgentWritable,
            }],
            ..Policy::default()
        };
        assert_eq!(
            policy.write_class("Work"),
            WriteClass::AgentWritable,
            "a declared zone must return its class"
        );
        assert_eq!(
            policy.write_class("Other"),
            WriteClass::ProposalOnly,
            "an undeclared zone falls back to the safe default"
        );
    }

    #[test]
    fn zero_coding_concurrency_fails_validate() {
        let mut cfg = validatable();
        cfg.tuning.dispatch.max_concurrent_coding_subagents = 0;
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("max_concurrent_coding_subagents"));
    }

    #[test]
    fn zero_reaction_depth_fails_validate() {
        let mut cfg = validatable();
        cfg.tuning.concurrency.max_reaction_depth = 0;
        let err = cfg.validate().unwrap_err();
        assert!(err.to_string().contains("max_reaction_depth"));
    }

    /// A session profile that declares authority and references a zone not in policy.zones.
    #[test]
    fn profile_referencing_undeclared_zone_fails_validate() {
        let mut cfg = validatable();
        cfg.topology.mcps.push(mcp("turbovault"));

        let mut profile = SessionProfile::empty("reading");
        profile.read = vec!["GhostTown".into()];
        cfg.topology.session_profiles = vec![profile];

        let err = cfg
            .validate()
            .expect_err("profile referencing an undeclared zone must fail");
        assert!(err.to_string().contains("undeclared zone"), "got: {}", err);
    }
}

// Sibling test module (split out so fallback-specific test growth doesn't push `builder.rs` over
// the module-health ratchet — see the waiver-rejection note in `code-metrics/module-health.toml`).
#[cfg(test)]
#[path = "builder_fallback_tests.rs"]
mod fallback_tests;

#[cfg(test)]
#[path = "builder_job_tests.rs"]
mod job_tests;

/// Test fixture: a `ProviderProfile` with sensible defaults. Hoisted out of `mod tests` so the
/// sibling `fallback_tests` module (in `builder_fallback_tests.rs`) can share it via
/// `super::provider_profile`. `mod tests` picks it up via its `use super::*;` import.
#[cfg(test)]
fn provider_profile(name: &str) -> crate::ProviderProfile {
    use crate::ProviderProfile;
    ProviderProfile {
        name: name.into(),
        kind: crate::ProviderKind::OpenAiCompat,
        base_url: format!("https://{name}.example.com"),
        default_model: "some-model".into(),
        api_key_env: format!("{}_API_KEY", name.to_uppercase()),
        model_env: None,
        extra_client_error_status: Vec::new(),
        fallback: None,
    }
}
