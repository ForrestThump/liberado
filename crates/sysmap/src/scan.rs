//! The Liberado topology adapter: reads `topology.toml` and turns the declared runtime instances
//! (providers, MCP servers, pools, profiles, projects, schedules, hooks, the vault, the notifier)
//! into [`MapNode`]s with the metadata the profile's rules key on. This is the one genuinely
//! Liberado-specific piece of the map — the cargo scanner and assembly live in `sysmap-core`.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use liberado_common::Consequence;
use liberado_config_loader::model::SessionProfile;
use liberado_config_loader::{CronSchedule, HookConfig, McpConfig, McpTransport, PoolConfig};
use liberado_config_loader::{ProjectConfig, Topology};

use crate::model::{Layer, MapNode, NodeKind};

/// An error while reading the runtime topology.
#[derive(Debug)]
pub enum ScanError {
    Io {
        path: PathBuf,
        source: Box<std::io::Error>,
    },
    Toml {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::Io { path, source } => write!(f, "reading {}: {source}", path.display()),
            ScanError::Toml { path, source } => write!(f, "parsing {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for ScanError {}

type Result<T> = std::result::Result<T, ScanError>;

/// The layer a runtime node is *grouped near* for coloring. Runtime nodes use their kind color for
/// the building itself; this value feeds only ordering and the detail panel, not the building
/// color (see [`crate::style::node_color`]).
pub fn runtime_layer(kind: &str) -> Layer {
    let layer = match kind {
        "provider" | "notifier" => "foundation",
        "mcp" | "hook" => "service",
        "pool" | "profile" | "schedule" => "kernel",
        "project" => "pack",
        "vault" => "store",
        _ => "unknown",
    };
    Layer::from(layer)
}

/// Load `topology.toml` from `config_dir` if present. `None` means "no runtime overlay".
pub fn load_topology(config_dir: Option<&Path>) -> Result<Option<Topology>> {
    let Some(dir) = config_dir else {
        return Ok(None);
    };
    let path = dir.join("topology.toml");
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).map_err(|e| ScanError::Io {
        path: path.clone(),
        source: Box::new(e),
    })?;
    let topo: Topology = toml::from_str(&raw).map_err(|e| ScanError::Toml {
        path: path.clone(),
        source: Box::new(e),
    })?;
    Ok(Some(topo))
}

fn enabled(v: &bool) -> bool {
    *v
}

/// Build runtime nodes from a loaded topology. These are the *instances* the wiring points at.
pub fn build_runtime_nodes(topo: &Topology) -> Vec<MapNode> {
    let mut nodes = Vec::new();

    // The vault is always present in a topology (it is the source of truth), but only meaningful
    // once a path is declared.
    let vault_meta = if topo.vault_path.as_os_str().is_empty() {
        BTreeMap::new()
    } else {
        BTreeMap::from([(
            "path".to_string(),
            topo.vault_path.to_string_lossy().into_owned(),
        )])
    };
    nodes.push(MapNode {
        id: "vault".to_string(),
        label: "vault".to_string(),
        kind: NodeKind::from("vault"),
        layer: runtime_layer("vault"),
        description: "The Obsidian vault — source of truth and write target".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta: vault_meta,
        enabled: true,
    });

    for p in &topo.providers {
        let mut meta = BTreeMap::from([
            ("base_url".to_string(), p.base_url.clone()),
            ("default_model".to_string(), p.default_model.clone()),
            ("api_key_env".to_string(), p.api_key_env.clone()),
        ]);
        if topo.provider == p.name {
            meta.insert("active".to_string(), "true".to_string());
        }
        nodes.push(MapNode {
            id: format!("provider:{}", p.name),
            label: p.name.clone(),
            kind: NodeKind::from("provider"),
            layer: runtime_layer("provider"),
            description: "Inference backend (OpenAI-compatible)".to_string(),
            deps: Vec::new(),
            dev_deps: Vec::new(),
            build_deps: Vec::new(),
            flows: Vec::new(),
            meta,
            enabled: true,
        });
    }

    for m in &topo.mcps {
        nodes.push(mcp_node(m));
    }

    for pool in &topo.pools {
        nodes.push(pool_node(pool));
    }

    for profile in &topo.session_profiles {
        nodes.push(profile_node(profile));
    }

    for project in &topo.projects {
        nodes.push(project_node(project));
    }

    for schedule in &topo.schedules {
        nodes.push(schedule_node(schedule));
    }

    for hook in &topo.hooks {
        nodes.push(hook_node(hook));
    }

    // The notifier is fixed infrastructure today (Telegram); it exists so the notify payload path
    // has a destination even without a topology declaring it.
    nodes.push(MapNode {
        id: "notifier:telegram".to_string(),
        label: "telegram".to_string(),
        kind: NodeKind::from("notifier"),
        layer: runtime_layer("notifier"),
        description: "Human-facing notification channel".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta: BTreeMap::new(),
        enabled: true,
    });

    nodes.sort_by(|a, b| a.id.cmp(&b.id));
    nodes
}

fn mcp_node(m: &McpConfig) -> MapNode {
    let mut meta = BTreeMap::from([
        ("consequence".to_string(), format!("{:?}", m.consequence)),
        (
            "transport".to_string(),
            transport_label(&m.transport).to_string(),
        ),
    ]);
    match &m.transport {
        McpTransport::Stdio { command, args } => {
            meta.insert("command".to_string(), command.clone());
            if !args.is_empty() {
                meta.insert("args".to_string(), args.join(" "));
            }
        }
        McpTransport::Http { url } => {
            meta.insert("url".to_string(), url.clone());
        }
        McpTransport::Managed => {
            meta.insert("managed".to_string(), "true".to_string());
        }
        McpTransport::Docker { image, .. } => {
            meta.insert("image".to_string(), image.clone());
        }
    }
    if m.default_zone.is_some() {
        meta.insert(
            "default_zone".to_string(),
            m.default_zone.clone().unwrap_or_default(),
        );
    }
    // The vault-write edge rule keys on this flag (see sysmap.toml `[[edge_rules]]`).
    meta.insert(
        "writes_vault".to_string(),
        if mcp_writes_vault(m) { "true" } else { "false" }.to_string(),
    );

    MapNode {
        id: format!("mcp:{}", m.name),
        label: m.name.clone(),
        kind: NodeKind::from("mcp"),
        layer: runtime_layer("mcp"),
        description: if m.description.is_empty() {
            "MCP server".to_string()
        } else {
            m.description.clone()
        },
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta,
        enabled: enabled(&m.enabled),
    }
}

fn pool_node(pool: &PoolConfig) -> MapNode {
    MapNode {
        id: format!("pool:{}", pool.name),
        label: pool.name.clone(),
        kind: NodeKind::from("pool"),
        layer: runtime_layer("pool"),
        description: "Authority-segregated dispatcher/executor pool".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta: BTreeMap::new(),
        enabled: enabled(&pool.enabled),
    }
}

fn profile_node(profile: &SessionProfile) -> MapNode {
    let mut meta: BTreeMap<String, String> = BTreeMap::new();
    if let Some(domain) = &profile.domain {
        meta.insert("domain".to_string(), domain.to_string());
    }
    if let Some(component) = &profile.component {
        meta.insert("component".to_string(), component.to_string());
    }
    if let Some(description) = &profile.description {
        meta.insert("note".to_string(), description.to_string());
    }
    MapNode {
        id: format!("profile:{}", profile.name),
        label: profile.name.clone(),
        kind: NodeKind::from("profile"),
        layer: runtime_layer("profile"),
        description: "Session profile (pack + authority hat)".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta,
        enabled: enabled(&profile.enabled),
    }
}

fn project_node(project: &ProjectConfig) -> MapNode {
    let mut meta = BTreeMap::from([
        (
            "root".to_string(),
            project.root.to_string_lossy().into_owned(),
        ),
        (
            "write_class".to_string(),
            format!("{:?}", project.write_class),
        ),
    ]);
    meta.insert("name".to_string(), project.name.clone());
    MapNode {
        id: format!("project:{}", project.name),
        label: project.name.clone(),
        kind: NodeKind::from("project"),
        layer: runtime_layer("project"),
        description: "Authorized coding workspace root".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta,
        enabled: enabled(&project.enabled),
    }
}

fn record_schedule_clock_meta(meta: &mut BTreeMap<String, String>, schedule: &CronSchedule) {
    if !schedule.days.is_empty() {
        meta.insert("days".to_string(), schedule.days.join(","));
    }
    if let Some(at) = &schedule.at {
        meta.insert("at".to_string(), at.clone());
    }
    if let Some(zone) = &schedule.timezone {
        meta.insert("timezone".to_string(), zone.clone());
    }
}

fn schedule_node(schedule: &CronSchedule) -> MapNode {
    let mut meta = BTreeMap::from([
        ("cron_expr".to_string(), schedule.cron_expr.clone()),
        ("goal".to_string(), schedule.goal.clone()),
    ]);
    record_schedule_clock_meta(&mut meta, schedule);
    if let Some(pool) = &schedule.pool {
        meta.insert("pool".to_string(), pool.clone());
    }
    if let Some(profile) = &schedule.profile {
        meta.insert("profile".to_string(), profile.clone());
    }
    MapNode {
        id: format!("schedule:{}", schedule.name),
        label: schedule.name.clone(),
        kind: NodeKind::from("schedule"),
        layer: runtime_layer("schedule"),
        description: "Cron schedule (temporal event source)".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta,
        enabled: enabled(&schedule.enabled),
    }
}

fn hook_node(hook: &HookConfig) -> MapNode {
    let mut meta = BTreeMap::from([
        ("secret_ref".to_string(), hook.secret_ref.clone()),
        ("goal".to_string(), hook.goal.clone()),
    ]);
    if let Some(pool) = &hook.pool {
        meta.insert("pool".to_string(), pool.clone());
    }
    if let Some(profile) = &hook.profile {
        meta.insert("profile".to_string(), profile.clone());
    }
    MapNode {
        id: format!("hook:{}", hook.name),
        label: hook.name.clone(),
        kind: NodeKind::from("hook"),
        layer: runtime_layer("hook"),
        description: "Webhook (network event source)".to_string(),
        deps: Vec::new(),
        dev_deps: Vec::new(),
        build_deps: Vec::new(),
        flows: Vec::new(),
        meta,
        enabled: enabled(&hook.enabled),
    }
}

fn transport_label(t: &McpTransport) -> &'static str {
    match t {
        McpTransport::Stdio { .. } => "stdio",
        McpTransport::Http { .. } => "http",
        McpTransport::Managed => "managed",
        McpTransport::Docker { .. } => "docker",
    }
}

/// Which MCPs write into vault zones (so we can draw their data path to the vault). A non-read-only
/// MCP that has a zone declared or a path-addressed write target writes the vault; `writes_vault =
/// false` is an explicit opt-out.
pub fn mcp_writes_vault(m: &McpConfig) -> bool {
    if m.consequence == Consequence::ReadOnly {
        return false;
    }
    if m.writes_vault == Some(false) {
        return false;
    }
    m.default_zone.is_some() || m.zone_from_arg.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_writes_vault_classifies_by_zone_declaration() {
        let read_only = McpConfig {
            name: "ro".into(),
            enabled: true,
            description: "reads".into(),
            consequence: Consequence::ReadOnly,
            transport: McpTransport::Managed,
            default_zone: None,
            tools: Vec::new(),
            zone_from_arg: None,
            write_tools: Vec::new(),
            read_tools: Vec::new(),
            vault_wide_writes: Vec::new(),
            write_path_args: std::collections::BTreeMap::new(),
            admin_tools: Vec::new(),
            writes_vault: None,
        };
        assert!(!mcp_writes_vault(&read_only));

        let fixed_zone = McpConfig {
            name: "w".into(),
            enabled: true,
            description: "writes".into(),
            consequence: Consequence::Reversible,
            transport: McpTransport::Managed,
            default_zone: Some("tasks".into()),
            tools: Vec::new(),
            zone_from_arg: None,
            write_tools: Vec::new(),
            read_tools: Vec::new(),
            vault_wide_writes: Vec::new(),
            write_path_args: std::collections::BTreeMap::new(),
            admin_tools: Vec::new(),
            writes_vault: None,
        };
        assert!(mcp_writes_vault(&fixed_zone));

        let opted_out = McpConfig {
            name: "opt".into(),
            enabled: true,
            description: "external writes".into(),
            consequence: Consequence::Reversible,
            transport: McpTransport::Managed,
            default_zone: None,
            tools: Vec::new(),
            zone_from_arg: None,
            write_tools: Vec::new(),
            read_tools: Vec::new(),
            vault_wide_writes: Vec::new(),
            write_path_args: std::collections::BTreeMap::new(),
            admin_tools: Vec::new(),
            writes_vault: Some(false),
        };
        assert!(!mcp_writes_vault(&opted_out));
    }

    #[test]
    fn runtime_layer_maps_every_known_kind_to_its_group() {
        // Each cargo-mutants arm-deletion used to fall through to `_ => "unknown"`. Pin the table
        // so dropping a single arm forces a test failure with the actual returned layer.
        for (kind, expected) in [
            ("provider", "foundation"),
            ("notifier", "foundation"),
            ("mcp", "service"),
            ("hook", "service"),
            ("pool", "kernel"),
            ("profile", "kernel"),
            ("schedule", "kernel"),
            ("project", "pack"),
            ("vault", "store"),
            ("mystery", "unknown"),
        ] {
            let layer = runtime_layer(kind);
            assert_eq!(
                layer.as_str(),
                expected,
                "runtime_layer({kind:?}) = {layer:?}, want {expected:?}"
            );
        }
    }

    fn node<'a>(nodes: &'a [MapNode], id: &str) -> &'a MapNode {
        nodes
            .iter()
            .find(|node| node.id == id)
            .unwrap_or_else(|| panic!("missing node {id}"))
    }

    fn runtime_topology() -> Topology {
        toml::from_str(
            r#"
vault_path = "/srv/vault"
provider = "alpha"

[[providers]]
name = "alpha"
base_url = "https://alpha.example"
default_model = "alpha-1"
api_key_env = "ALPHA_KEY"

[[providers]]
name = "beta"
base_url = "https://beta.example"
default_model = "beta-1"
api_key_env = "BETA_KEY"

[[mcps]]
name = "stdio"
description = "stdio tools"
consequence = "reversible"
transport = { kind = "stdio", command = "npx", args = ["-y", "stdio-mcp"] }
default_zone = "tasks"

[[mcps]]
name = "http"
description = ""
consequence = "read_only"
transport = { kind = "http", url = "http://127.0.0.1:9000/mcp" }

[[mcps]]
name = "docker"
description = "container tools"
consequence = "reversible"
transport = { kind = "docker", image = "ghcr.io/example/tools:latest" }
writes_vault = false

[[mcps]]
name = "managed"
description = "managed tools"
consequence = "reversible"
transport = { kind = "managed" }
zone_from_arg = "path"
write_tools = ["write"]

[[pools]]
name = "workers"
enabled = false

[[session_profiles]]
name = "full"
enabled = false
domain = "life"
component = "life-hat"
description = "full profile"

[[session_profiles]]
name = "bare"

[[projects]]
name = "repo"
root = "/srv/repo"
write_class = "agent_writable"
enabled = false

[[schedules]]
name = "nightly"
enabled = false
days = ["mon", "wed"]
at = "02:00"
timezone = "America/Chicago"
goal = "back up"
pool = "workers"
profile = "full"

[[hooks]]
name = "deploy"
enabled = false
secret_ref = "DEPLOY_SECRET"
goal = "deploy"
pool = "workers"
profile = "full"
"#,
        )
        .expect("runtime topology fixture")
    }

    #[test]
    fn build_runtime_nodes_cover_every_kind_and_transport() {
        let nodes = build_runtime_nodes(&runtime_topology());
        assert!(nodes.windows(2).all(|pair| pair[0].id <= pair[1].id));

        assert_vault_and_provider_nodes(&nodes);
        assert_mcp_transport_nodes(&nodes);
        assert_profile_and_project_nodes(&nodes);
        assert_schedule_hook_and_notifier_nodes(&nodes);
    }

    fn assert_vault_and_provider_nodes(nodes: &[MapNode]) {
        let vault = node(nodes, "vault");
        assert_eq!(vault.layer.as_str(), "store");
        assert_eq!(
            vault.meta.get("path").map(String::as_str),
            Some("/srv/vault")
        );
        assert!(vault.enabled);

        let alpha = node(nodes, "provider:alpha");
        assert_eq!(alpha.layer.as_str(), "foundation");
        assert_eq!(
            alpha.meta.get("base_url").map(String::as_str),
            Some("https://alpha.example")
        );
        assert_eq!(alpha.meta.get("active").map(String::as_str), Some("true"));
        let beta = node(nodes, "provider:beta");
        assert!(!beta.meta.contains_key("active"));
    }

    fn assert_mcp_transport_nodes(nodes: &[MapNode]) {
        let stdio = node(nodes, "mcp:stdio");
        assert_eq!(
            stdio.meta.get("transport").map(String::as_str),
            Some("stdio")
        );
        assert_eq!(stdio.meta.get("command").map(String::as_str), Some("npx"));
        assert_eq!(
            stdio.meta.get("args").map(String::as_str),
            Some("-y stdio-mcp")
        );
        assert_eq!(
            stdio.meta.get("default_zone").map(String::as_str),
            Some("tasks")
        );
        assert_eq!(
            stdio.meta.get("writes_vault").map(String::as_str),
            Some("true")
        );

        let http = node(nodes, "mcp:http");
        assert_eq!(http.description, "MCP server");
        assert_eq!(http.meta.get("transport").map(String::as_str), Some("http"));
        assert_eq!(
            http.meta.get("url").map(String::as_str),
            Some("http://127.0.0.1:9000/mcp")
        );
        assert_eq!(
            http.meta.get("writes_vault").map(String::as_str),
            Some("false")
        );

        let docker = node(nodes, "mcp:docker");
        assert_eq!(
            docker.meta.get("transport").map(String::as_str),
            Some("docker")
        );
        assert_eq!(
            docker.meta.get("image").map(String::as_str),
            Some("ghcr.io/example/tools:latest")
        );

        let managed = node(nodes, "mcp:managed");
        assert_eq!(
            managed.meta.get("transport").map(String::as_str),
            Some("managed")
        );
        assert_eq!(
            managed.meta.get("managed").map(String::as_str),
            Some("true")
        );
    }

    fn assert_profile_and_project_nodes(nodes: &[MapNode]) {
        let pool = node(nodes, "pool:workers");
        assert_eq!(pool.layer.as_str(), "kernel");
        assert!(!pool.enabled);

        let full = node(nodes, "profile:full");
        assert_eq!(full.layer.as_str(), "kernel");
        assert_eq!(full.meta.get("domain").map(String::as_str), Some("life"));
        assert_eq!(
            full.meta.get("component").map(String::as_str),
            Some("life-hat")
        );
        assert_eq!(
            full.meta.get("note").map(String::as_str),
            Some("full profile")
        );
        assert!(!full.enabled);
        let bare = node(nodes, "profile:bare");
        assert!(bare.meta.is_empty());

        let project = node(nodes, "project:repo");
        assert_eq!(project.layer.as_str(), "pack");
        assert_eq!(
            project.meta.get("root").map(String::as_str),
            Some("/srv/repo")
        );
        assert_eq!(
            project.meta.get("write_class").map(String::as_str),
            Some("AgentWritable")
        );
        assert_eq!(project.meta.get("name").map(String::as_str), Some("repo"));
        assert!(!project.enabled);
    }

    fn assert_schedule_hook_and_notifier_nodes(nodes: &[MapNode]) {
        let schedule = node(nodes, "schedule:nightly");
        assert_eq!(schedule.layer.as_str(), "kernel");
        assert_eq!(
            schedule.meta.get("days").map(String::as_str),
            Some("mon,wed")
        );
        assert_eq!(schedule.meta.get("at").map(String::as_str), Some("02:00"));
        assert_eq!(
            schedule.meta.get("timezone").map(String::as_str),
            Some("America/Chicago")
        );
        assert_eq!(
            schedule.meta.get("pool").map(String::as_str),
            Some("workers")
        );
        assert_eq!(
            schedule.meta.get("profile").map(String::as_str),
            Some("full")
        );
        assert!(!schedule.enabled);

        let hook = node(nodes, "hook:deploy");
        assert_eq!(hook.layer.as_str(), "service");
        assert_eq!(
            hook.meta.get("secret_ref").map(String::as_str),
            Some("DEPLOY_SECRET")
        );
        assert_eq!(hook.meta.get("pool").map(String::as_str), Some("workers"));
        assert_eq!(hook.meta.get("profile").map(String::as_str), Some("full"));
        assert!(!hook.enabled);

        let notifier = node(nodes, "notifier:telegram");
        assert_eq!(notifier.layer.as_str(), "foundation");
        assert!(notifier.enabled);
        assert!(notifier.meta.is_empty());
    }

    #[test]
    fn build_runtime_nodes_without_a_vault_path_leave_vault_meta_empty() {
        let nodes = build_runtime_nodes(&Topology::default());
        let vault = node(&nodes, "vault");
        assert!(vault.meta.is_empty());
        assert!(
            node(&nodes, "provider:deepseek")
                .meta
                .contains_key("active")
        );
    }

    #[test]
    fn load_topology_returns_none_without_a_config_dir_or_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_topology(None).unwrap().is_none());
        assert!(load_topology(Some(dir.path())).unwrap().is_none());
    }

    #[test]
    fn load_topology_reports_invalid_utf8_as_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("topology.toml");
        fs::write(&path, [0xff, 0xfe]).unwrap();

        let error = load_topology(Some(dir.path())).unwrap_err();
        match &error {
            ScanError::Io { path: reported, .. } => assert_eq!(reported, &path),
            other => panic!("expected Io error, got {other:?}"),
        }
        assert!(
            error
                .to_string()
                .starts_with(&format!("reading {}:", path.display()))
        );
    }

    #[test]
    fn load_topology_reports_invalid_toml_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("topology.toml");
        fs::write(&path, "vault_path = [").unwrap();

        let error = load_topology(Some(dir.path())).unwrap_err();
        match &error {
            ScanError::Toml { path: reported, .. } => assert_eq!(reported, &path),
            other => panic!("expected Toml error, got {other:?}"),
        }
        assert!(
            error
                .to_string()
                .starts_with(&format!("parsing {}:", path.display()))
        );
    }
}
