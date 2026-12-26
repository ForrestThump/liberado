//! Split from `lib.rs` for module-health boundaries.

use super::*;
use std::sync::Arc;

/// Serializes every env var these helpers touch. `pub(crate)` because the rewind HTTP tests
/// set `LIBERADO_DATA_DIR` too — two locks over one variable would serialize nothing.
pub(crate) static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn webui_dist_env_overrides_the_builtin_directory() {
    let _g = ENV_LOCK.lock().await;
    // SAFETY(test): serialized above; restored before the guard drops.
    unsafe {
        std::env::set_var("LIBERADO_WEBUI_DIST", "/srv/custom-dist");
    }
    assert_eq!(dist_dir(), "/srv/custom-dist");
    unsafe {
        std::env::remove_var("LIBERADO_WEBUI_DIST");
    }
    assert_eq!(dist_dir(), DIST_DIR);
}

/// The legacy port variable still moves the port, and it now resolves to a full address so
/// that the one thing it must not be able to do — widen the interface — is visible here.
/// Address parsing and the non-loopback refusal have their own tests in `auth::bind`.
#[tokio::test]
async fn port_resolves_from_env_then_default() {
    let _g = ENV_LOCK.lock().await;
    let api = liberado_config::ApiConfig::default();
    unsafe {
        std::env::set_var("LIBERADO_PORT", "5599");
    }
    let from_env = auth::resolve_bind(None, std::env::var("LIBERADO_PORT").ok().as_deref(), &api)
        .expect("port resolves");
    assert_eq!(from_env.addr.to_string(), "127.0.0.1:5599");
    unsafe {
        std::env::remove_var("LIBERADO_PORT");
    }
    let default = auth::resolve_bind(None, None, &api).expect("default resolves");
    assert_eq!(default.addr.to_string(), "127.0.0.1:4201");
}

fn config_with_vault(path: &str) -> liberado_bootstrap::Config {
    let mut config = liberado_bootstrap::Config::default();
    config.topology.vault_path = std::path::PathBuf::from(path);
    config
}

#[test]
fn vault_path_cli_argument_wins_then_config_then_error() {
    let with_config = config_with_vault("/vault/from/config");
    assert_eq!(
        resolve_vault_path("/vault/from/cli".into(), &with_config).unwrap(),
        "/vault/from/cli",
        "the CLI argument wins"
    );
    assert_eq!(
        resolve_vault_path(String::new(), &with_config).unwrap(),
        "/vault/from/config",
        "an empty argument falls back to topology"
    );
    let empty = liberado_bootstrap::Config::default();
    assert!(
        resolve_vault_path("  ".into(), &empty).is_err(),
        "both empty is a hard error, not a silent default"
    );
}

#[test]
fn main_agent_budget_reads_the_configured_ceiling_and_keeps_the_default() {
    let default = liberado_config::MainAgentConfig::default();
    assert_eq!(
        main_agent_budget(&default).max_turns,
        liberado_executor::DEFAULT_MAX_TURNS
    );

    let mut configured = default;
    configured.max_turns = Some(12);
    assert_eq!(main_agent_budget(&configured).max_turns, 12);
}

#[cfg(feature = "coding")]
#[test]
fn coding_pack_refuses_an_unknown_configured_worker() {
    let mut config = liberado_bootstrap::Config::default();
    config.tuning.coder = Some(
        serde_json::from_value(serde_json::json!({
            "control_plane": { "default_worker": "missing-worker" }
        }))
        .expect("raw coder tuning"),
    );
    let error = coding_pack::coder_tuning_from_config(&config)
        .expect_err("invalid worker config must stop coding-pack assembly");

    assert!(error.to_string().contains("missing-worker"));
}

fn tool(name: &str) -> liberado_provider::ToolDef {
    liberado_provider::ToolDef {
        name: name.into(),
        description: String::new(),
        parameters: serde_json::json!({}),
    }
}

struct FixedRuntime(Vec<liberado_provider::ToolDef>);
#[async_trait::async_trait]
impl ToolRuntime for FixedRuntime {
    fn catalog(&self) -> Vec<liberado_provider::ToolDef> {
        self.0.clone()
    }
    async fn invoke(&self, _: &liberado_provider::ToolInvocation) -> Result<String, String> {
        Err("unused".into())
    }
}

fn runtime_with(names: &[&str]) -> Arc<dyn ToolRuntime> {
    Arc::new(FixedRuntime(names.iter().map(|n| tool(n)).collect()))
}

fn caps_granting(mcps: &[&str]) -> CapabilitySet {
    let mut caps = CapabilitySet::empty();
    for m in mcps {
        caps.grant(liberado_common::Capability::ExecuteMcp((*m).into()));
    }
    caps
}

/// Normal mode exposes the whole live registry; delegation mode collapses to built-in face
/// tools (`delegate` + `create_agent`) plus only MCP-granted tools — and never an ungranted one.
/// (`create_agent` is still privilege-gated per session at runtime; the boot log lists it so ops
/// know the face can offer it.) Private workspace tools are appended in both modes
/// when the workspace is offered, and omitted when it is not.
#[tokio::test]
async fn face_tool_surface_follows_delegation_and_grants() {
    let runtime = runtime_with(&["delegate", "memory:search", "vault:write", "plain_tool"]);
    let workspace: Vec<String> = liberado_main_agent::WORKSPACE_TOOL_NAMES
        .iter()
        .copied()
        .map(str::to_string)
        .collect();

    // Full surface outside delegation, plus the private workspace tools.
    let (names, count) = face_tool_surface(&runtime, false, &CapabilitySet::empty(), true);
    assert_eq!(count, 4 + workspace.len());
    assert!(names.contains(&"memory:search".to_string()));
    assert!(names.contains(&"plain_tool".to_string()));
    assert_eq!(
        &names[names.len() - workspace.len()..],
        workspace.as_slice()
    );

    // Delegation without grants: built-in face tools, then the workspace tools.
    let (names, count) = face_tool_surface(&runtime, true, &CapabilitySet::empty(), true);
    let mut expected = vec!["delegate".to_string(), "create_agent".to_string()];
    expected.extend(workspace.iter().cloned());
    assert_eq!(names, expected, "{names:?}");
    assert_eq!(count, expected.len());

    // Delegation with a memory grant: face builtins + memory tools; vault stays out.
    let (names, count) = face_tool_surface(&runtime, true, &caps_granting(&["memory"]), true);
    assert_eq!(count, 3 + workspace.len(), "{names:?}");
    assert!(names.contains(&"delegate".to_string()));
    assert!(names.contains(&"create_agent".to_string()));
    assert!(names.contains(&"memory:search".to_string()));
    assert!(!names.contains(&"vault:write".to_string()));
    assert_eq!(
        &names[names.len() - workspace.len()..],
        workspace.as_slice()
    );

    // A closed or unwired workspace does not appear in the boot log.
    let (names, count) = face_tool_surface(&runtime, false, &CapabilitySet::empty(), false);
    assert_eq!(
        names,
        vec![
            "delegate".to_string(),
            "memory:search".to_string(),
            "vault:write".to_string(),
            "plain_tool".to_string(),
        ]
    );
    assert_eq!(count, 4);
}

/// The store opens under the resolved sessions root: a stub returning an empty path would
/// strand every conversation in the current directory.
#[tokio::test]
async fn open_session_store_opens_under_the_resolved_root() {
    let dir = tempfile::tempdir().unwrap();
    let _g = ENV_LOCK.lock().await;
    unsafe {
        std::env::set_var("LIBERADO_DATA_DIR", dir.path());
    }
    let expected_root = liberado_bootstrap::sessions_dir();
    let config = liberado_bootstrap::Config::default();
    let (root, store) = open_session_store(&config).await;
    unsafe {
        std::env::remove_var("LIBERADO_DATA_DIR");
    }
    drop(_g);
    assert_eq!(
        root, expected_root,
        "the store lives where the rest of the daemon looks for it"
    );
    let headers = store.list_sessions().await;
    assert!(
        headers.is_empty(),
        "a fresh store lists nothing, but must answer: {headers:?}"
    );
    // The default config wires the conservative default agent_profiles set; the store's
    // getter should reflect that exact set after open.
    assert!(
        store.agent_profiles().is_default(),
        "default-config open_session_store wires AgentProfiles::default(): {:?}",
        store.agent_profiles().names()
    );
}

#[test]
fn open_live_surfaces_reads_an_empty_ledger_from_a_fresh_data_dir() {
    let dir = tempfile::tempdir().unwrap();
    let config = liberado_bootstrap::Config::default();
    let surfaces = open_live_surfaces(&config, dir.path());
    assert!(
        surfaces.profiles.list_json()["profiles"].is_array(),
        "a fresh data dir still lists topology profiles"
    );
    assert!(
        !surfaces.plugins.is_disabled("vault"),
        "a missing plugin ledger disables nothing"
    );
}

#[test]
fn unmigrated_dispatcher_mcps_reports_missing_grants_in_direct_mode_only() {
    use liberado_common::{Capability, CapabilitySet};

    let mut main_caps = CapabilitySet::empty();
    main_caps.grant(Capability::ExecuteMcp("turbovault".into()));
    let mut disp_caps = CapabilitySet::empty();
    disp_caps.grant(Capability::ExecuteMcp("turbovault".into()));
    disp_caps.grant(Capability::ExecuteMcp("weather".into()));
    disp_caps.grant(Capability::ExecuteMcp("calendar".into()));

    assert_eq!(
        unmigrated_dispatcher_mcps(false, &main_caps, &disp_caps),
        vec!["calendar".to_string(), "weather".to_string()]
    );
    assert!(
        unmigrated_dispatcher_mcps(true, &main_caps, &disp_caps).is_empty(),
        "delegation mode keeps dispatcher grants active"
    );
}

#[test]
fn resolve_skill_dirs_finds_exe_relative_config_and_vault_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let exe_dir = tmp.path().join("bin");
    let exe_skills = exe_dir.join("skills").join("personal");
    let share_skills = tmp
        .path()
        .join("share")
        .join("liberado")
        .join("skills")
        .join("personal");
    let cfg_dir = tmp.path().join("cfg");
    let cfg_skills = cfg_dir.join("skills");
    let vault_dir = tmp.path().join("vault");
    let vault_skills = vault_dir.join("skills");
    for d in [&exe_skills, &share_skills, &cfg_skills, &vault_skills] {
        std::fs::create_dir_all(d).unwrap();
    }
    let cfg = liberado_config::ToolSurfacingConfig::default();
    let resolved = resolve_skill_dirs_with_roots(&cfg, &vault_dir, Some(&exe_dir), Some(&cfg_dir));
    assert!(resolved.contains(&exe_skills));
    assert!(resolved.contains(&share_skills));
    assert!(resolved.contains(&cfg_skills));
    assert!(resolved.contains(&vault_skills));
}
