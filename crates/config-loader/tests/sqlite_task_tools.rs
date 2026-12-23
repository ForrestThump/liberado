//! Liberado agent grants must not offer turbovault `tasks_*` tools, and the agents that
//! handle the owner's tasks must hold the SQLite life task tools.
//!
//! These assert against the committed files rather than a hand-built `Policy`, because the
//! defect being guarded is the shipped grant being wrong.

use std::path::{Path, PathBuf};

use liberado_common::Capability;
use liberado_config_loader::model::McpGrant;
use liberado_config_loader::{Config, Policy, Topology};

const LIFE_MCP: &str = "liberado-life";

const LIFE_TASK_TOOLS: &[&str] = &[
    "life_list_tasks",
    "life_create_task",
    "life_update_task",
    "life_complete_task",
    "life_reopen_task",
    "life_snooze_task",
    "life_archive_task",
];

const LIFE_HABIT_TOOLS: &[&str] = &[
    "life_list_habits",
    "life_checkin_habit",
    "life_habit_history",
    "life_habit_due_days",
    "life_archive_habit",
    "life_set_habit_reminders",
    "life_set_habit_recurrence",
    "life_clear_habit_recurrence",
];

const TASK_AGENTS: &[&str] = &["main-agent", "dispatcher", "life"];

const TURBOVAULT_TASK_TOOLS: &[&str] = &[
    "tasks_list",
    "tasks_overdue",
    "tasks_tags",
    "tasks_config",
    "tasks_create",
    "tasks_complete",
    "tasks_update",
    "tasks_delete",
];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn load_pair(dir: &Path) -> Config {
    let topology: Topology = toml::from_str(&read(&dir.join("topology.toml")))
        .unwrap_or_else(|e| panic!("parse {}: {e}", dir.join("topology.toml").display()));
    let policy: Policy = toml::from_str(&read(&dir.join("policy.toml")))
        .unwrap_or_else(|e| panic!("parse {}: {e}", dir.join("policy.toml").display()));
    Config {
        topology,
        policy,
        tuning: Default::default(),
    }
}

fn committed_configs() -> Vec<(String, Config)> {
    let root = repo_root();
    vec![
        (
            "deploy/homelab/config".into(),
            load_pair(&root.join("deploy/homelab/config")),
        ),
        (
            "config.example".into(),
            load_pair(&root.join("config.example")),
        ),
    ]
}

fn grant_offers_turbovault_task(caps: &[Capability], tool: &str) -> bool {
    let qualified = format!("turbovault:{tool}");
    caps.iter().any(|cap| match cap {
        Capability::ExecuteMcp(name) => name == "turbovault",
        Capability::ExecuteTool(name) => name == &qualified,
        _ => false,
    })
}

fn profile_offers_turbovault_task(mcps: &[McpGrant], tool: &str) -> bool {
    mcps.iter().any(|entry| match entry {
        McpGrant::Whole(name) => name == "turbovault",
        McpGrant::Narrowed { name, tools } => {
            name == "turbovault" && tools.iter().any(|t| t == tool)
        }
    })
}

#[test]
fn committed_agent_grants_do_not_offer_turbovault_tasks_tools() {
    for (label, cfg) in committed_configs() {
        cfg.validate()
            .unwrap_or_else(|e| panic!("{label} does not validate: {e}"));

        for grant in &cfg.policy.grants {
            for tool in TURBOVAULT_TASK_TOOLS {
                assert!(
                    !grant_offers_turbovault_task(&grant.capabilities, tool),
                    "{label} grant '{}' offers turbovault:{tool}",
                    grant.component
                );
            }
        }

        for profile in &cfg.topology.session_profiles {
            if !profile.declares_authority() {
                continue;
            }
            for tool in TURBOVAULT_TASK_TOOLS {
                assert!(
                    !profile_offers_turbovault_task(&profile.mcps, tool),
                    "{label} session profile '{}' offers turbovault:{tool}",
                    profile.name
                );
            }
        }
    }
}

#[test]
fn task_agents_hold_the_sqlite_life_task_tools() {
    for (label, cfg) in committed_configs() {
        assert!(
            cfg.topology.mcps.iter().any(|m| m.name == LIFE_MCP),
            "{label} topology must register {LIFE_MCP}"
        );
        for agent in TASK_AGENTS {
            let caps = cfg.policy.capabilities_for(agent);
            for tool in LIFE_TASK_TOOLS.iter().chain(LIFE_HABIT_TOOLS) {
                let qualified = format!("{LIFE_MCP}:{tool}");
                assert!(
                    caps.grants_tool(&qualified),
                    "{label} grant '{agent}' is missing {qualified}"
                );
            }
        }
    }
}

fn prompt_const(src: &str, name: &str) -> String {
    let start = src
        .find(&format!("pub const {name}"))
        .unwrap_or_else(|| panic!("missing const {name}"));
    let rest = &src[start..];
    let open = rest
        .find('"')
        .unwrap_or_else(|| panic!("const {name} has no string"));
    let body = &rest[open + 1..];
    let end = body
        .find("\";")
        .unwrap_or_else(|| panic!("const {name} is not a closed string"));
    body[..end].to_string()
}

#[test]
fn task_prompts_name_sqlite_life_tools_and_omit_vault_list_tasks() {
    let root = repo_root();
    let prompts = [
        (
            "dispatcher",
            root.join("crates/dispatcher/src/lib.rs"),
            "DEFAULT_SYSTEM_PROMPT",
        ),
        (
            "subagent",
            root.join("crates/orchestrator/src/lib.rs"),
            "SUBAGENT_PREAMBLE",
        ),
        (
            "face",
            root.join("crates/main-agent/src/lib.rs"),
            "HUMAN_INTERFACE_SYSTEM_PROMPT",
        ),
    ];
    for (label, path, name) in prompts {
        let text = prompt_const(&read(&path), name);
        assert!(
            text.contains("life_list_tasks"),
            "{label} prompt must name life_list_tasks"
        );
        assert!(
            text.contains("SQLite"),
            "{label} prompt must say tasks live in SQLite"
        );
        let stripped = text.replace("life_list_tasks", "");
        assert!(
            !stripped.contains("list_tasks"),
            "{label} prompt still names list_tasks"
        );
    }
}
