//! Pools, coding projects, preflight profiles, and `[[session_profiles]]`.

use std::path::PathBuf;

use liberado_common::{Capability, CapabilitySet, Zone};
use serde::{Deserialize, Serialize};

use super::default_true;

/// A named dispatcher/executor pool (Decision 18 checkpoint #3): authority segregation only, not
/// coordination — pools never communicate with each other, because cross-pool/agent coordination is
/// explicitly out of scope. A pool's authority is just `Policy::capabilities_for(name)` — no new
/// capability mechanism, the name *is* the component. v1 shares the same provider/tuning as every
/// other pool; only the capability grant differs (see this crate's `CronSchedule`/`HookConfig`
/// `pool` fields for how an event gets routed to one).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PoolConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// A declared **coding project** (coding-tui S3 / G4) — an authorized workspace root.
///
/// The human typing `/goal in <name>` is the authorization *moment*; this config entry is the
/// authorization *fact*. Undeclared paths are refused for coding sessions (`PolicyDenied`), the
/// same fail-safe default the zone model uses for unlisted vault zones.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectConfig {
    /// Stable id used by `/goal in <name>` and `payload.project`.
    pub name: String,
    /// Absolute filesystem root the coding pack may use as `workspace_root` (or a subdirectory of).
    pub root: PathBuf,
    /// Whether agents may write directly under this root. Coding sessions require
    /// `WriteClass::AgentWritable` (or `WriteClass::Shared`); `WriteClass::ProposalOnly`
    /// (and human-only) refuse the session at start — a coding loop that cannot write is useless.
    #[serde(default = "default_project_write_class")]
    pub write_class: liberado_common::WriteClass,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Ship / fast / deep preflight profiles (language-agnostic ordered commands).
    /// See `config.example/topology.toml`.
    #[serde(default)]
    pub preflight: ProjectPreflightConfig,
}

impl ProjectConfig {
    /// This project's ship steps in the `payload.preflight` shape the coding pack reads.
    ///
    /// `None` when the project declares no ship profile, which the pack then answers with its
    /// built-in defaults for `liberado` and with no bar at all for anything else.
    ///
    /// Lives here rather than at a call site because two entry points need it and they must not
    /// disagree: the HTTP API injects it into a goal payload, and the ACP bridge builds the same
    /// payload for a dispatched run. A second hand-rolled copy is how one path silently acquires
    /// a different bar from the other.
    pub fn ship_preflight_payload(&self) -> Option<serde_json::Value> {
        profile_payload("ship", self.preflight.ship.as_ref()?)
    }

    /// Interactive ACP `done` steps in the same payload shape as [`Self::ship_preflight_payload`].
    ///
    /// `None` when the project declares no interactive profile (or an empty one). The converse
    /// path must not invent commands — unlike ship, there is no built-in default for `liberado`.
    pub fn interactive_preflight_payload(&self) -> Option<serde_json::Value> {
        profile_payload("interactive", self.preflight.interactive.as_ref()?)
    }
}

/// Flatten a profile's script (if any) plus ordered steps into the JSON the pack and ACP read.
///
/// A shared script is the first step when declared: it is the entrypoint CI is meant to call too,
/// so running it is the closest thing to running CI itself.
fn profile_payload(profile: &str, cfg: &PreflightProfileConfig) -> Option<serde_json::Value> {
    let mut steps = Vec::new();
    if let Some(script) = &cfg.script
        && !script.is_empty()
    {
        steps.push(serde_json::json!({ "name": "script", "run": script }));
    }
    for s in &cfg.steps {
        steps.push(serde_json::json!({
            "name": s.name,
            "run": s.run,
            "timeout_secs": s.timeout_secs,
            "required": s.required,
        }));
    }
    if steps.is_empty() {
        return None;
    }
    Some(serde_json::json!({
        "required": true,
        "profile": profile,
        "steps": steps,
    }))
}

/// Project-level preflight profiles (`ship` is the merge bar; `interactive` is the ACP `done` bar).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ProjectPreflightConfig {
    /// CI-equivalent (or stricter) steps before ready / PR.
    #[serde(default)]
    pub ship: Option<PreflightProfileConfig>,
    /// Optional short profile (docs-only / explicit opt-in).
    #[serde(default)]
    pub fast: Option<PreflightProfileConfig>,
    /// Same-session checks when the interactive agent calls `done`. Commands live in the
    /// project file; the pack does not invent them.
    #[serde(default)]
    pub interactive: Option<PreflightProfileConfig>,
}

/// One named profile: either a single script or an ordered step list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PreflightProfileConfig {
    /// If set, run as one step (preferred shared entrypoint with CI).
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub steps: Vec<PreflightStepConfig>,
}

/// One preflight command from topology.toml.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreflightStepConfig {
    pub name: String,
    /// Shell command line.
    pub run: String,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default = "default_true")]
    pub required: bool,
}

pub(super) fn default_project_write_class() -> liberado_common::WriteClass {
    // Declaring a project is an explicit allow; default to direct agent writes so operators are not
    // surprised by a listed project that still refuses every coding goal.
    liberado_common::WriteClass::AgentWritable
}

/// A named **session profile** (session-focus S6) — "run this pack wearing this hat".
///
/// A profile is the goal-session analogue of a [`PoolConfig`]: authority segregation plus a little
/// pack-local flavor. It answers three questions and nothing else:
///
/// * `domain` — which registered domain pack runs the session (`"life"`, `"coding"`, …).
/// * `component` — the capability grant key. Like a pool, the **name is the component**: the
///   session's authority is exactly `Policy::capabilities_for(component)`, no new mechanism. This
///   is what lets a `research` profile on the life pack hold strictly less than the default one —
///   including omitting [`Capability::AskHuman`](liberado_common::Capability::AskHuman), which
///   makes the session structurally unable to interrupt a human.
/// * `overrides` — an **opaque** blob the pack parses itself (role, model, prompt path, …). The
///   config stack deliberately does not interpret it, exactly like `[tuning.coder]`: adding a knob
///   to a pack must never require a change here.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionProfile {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Which domain pack runs sessions started under this profile.
    ///
    /// `None` for a **chat profile**: a conversation has no pack, it has the face agent. Only
    /// `/spawn` and `POST /api/goals` need a domain, and they reject a profile without one rather
    /// than guessing.
    #[serde(default)]
    pub domain: Option<String>,
    /// One line for the picker, shown next to the name. Absent renders as just the name.
    #[serde(default)]
    pub description: Option<String>,
    /// Capability grant key — `policy.toml`'s `[[grants]] component = "…"`. Defaults to `name`
    /// (the pool rule: the name *is* the component) when omitted.
    ///
    /// **Only for a profile that declares no authority of its own.** This is the original shape and
    /// stays exactly as it was; a profile that declares [`mcps`](Self::mcps)/[`read`](Self::read)/
    /// [`write`](Self::write) must not also set it (rejected at load — two sources for one answer).
    #[serde(default)]
    pub component: Option<String>,
    /// An upper bound on what this profile may declare, named as a `policy.toml` grant key.
    ///
    /// Optional and explicit. When set, the profile's declared authority is **narrowed** against
    /// that grant, so `policy.toml` stays a hard ceiling and a profile cannot widen past what the
    /// operator allowed there — asking for an MCP the ceiling lacks resolves to nothing rather than
    /// granting it. When absent, the declared authority stands on its own.
    ///
    /// Deliberately not defaulted to `name`, unlike [`component`](Self::component): a ceiling that
    /// appears by accident because no grant of that name exists would narrow every declaration to
    /// nothing, and a profile silently granting no tools is the worst failure this could have.
    #[serde(default)]
    pub ceiling: Option<String>,
    /// Vault zones this profile may read, by zone name.
    ///
    /// Expanded into [`Capability::Read`](liberado_common::Capability::Read). Stated rather than
    /// inferred from the granted tools: a tool's declared zone can change under you, and a profile's
    /// reach should not move because an MCP edited its descriptor.
    #[serde(default)]
    pub read: Vec<String>,
    /// Vault zones this profile may write, by zone name.
    ///
    /// An **empty list says "reads only" out loud**, which matters because the execute capability is
    /// not sufficient on its own: `RiskGatedToolRuntime` checks `Write(Zone)` separately (since
    /// 2026-07-14 — before that a grant with `ExecuteMcp` and no `Write` could write the whole
    /// vault). A profile granting `turbovault:write_note` with no zone here produces an agent that
    /// sees the tool and is refused when it calls it.
    #[serde(default)]
    pub write: Vec<String>,
    /// The tools this profile may call — a whole server, or named tools within one.
    #[serde(default)]
    pub mcps: Vec<McpGrant>,
    /// Whether the face agent may `delegate` in this session. `None` inherits
    /// `topology.main_agent.delegation_mode`, except when the resolved grant is only
    /// `Read` and `ReadSummary` (and not empty). That grant resolves to `false`.
    /// `AskHuman` is not a read, so a coding chat still inherits. An explicit
    /// `true` or `false` is kept. An empty grant still inherits.
    #[serde(default)]
    pub delegation: Option<bool>,
    /// Private file tools for chats under this profile.
    ///
    /// Omit the key, or set `true`, and a turn attaches `workspace_list`,
    /// `workspace_read`, `workspace_write`, `workspace_delete`, and
    /// `workspace_download` when the workspace root opens. `false` leaves them
    /// off that turn. The risk gate then refuses a call. Existing profiles stay
    /// on: the default is `true`.
    #[serde(default = "default_true")]
    pub workspace: bool,
    /// Model to pin for sessions under this profile. `None` = the daemon's current face model.
    ///
    /// An id that contains `/` fails load when the provider that would receive it (this
    /// profile's `provider`, or `topology.provider`) has a `default_model` with no `/`.
    /// Startup does not call `list_models` (`validate_model_routes`).
    #[serde(default)]
    pub model: Option<String>,
    /// `[[providers]]` entry this profile's model is sent to. `None` keeps
    /// `topology.provider` (the daemon default). Read again on every turn from the
    /// live profile, not stored on the session, so a pinned model picks up a
    /// provider change without recreating the session. An unknown id, or an entry
    /// with an empty `base_url` or `api_key_env`, fails config load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Extra system-prompt text for this profile, appended to the base prompt.
    #[serde(default)]
    pub prompt_append: Option<String>,
    /// Kernel idle budget for interactive sessions under this profile (E5): how long the hub waits
    /// on human input before `BudgetExhausted`. `None` = wait indefinitely (or the per-goal
    /// `GoalSpec.max_idle_secs` wins when set). Interactive coding profiles typically want hours.
    #[serde(default)]
    pub max_idle_secs: Option<u64>,
    /// Face-agent turn ceiling for chat sessions on this profile.
    ///
    /// `None` keeps `[main_agent] max_turns`, or the compiled default of 8 when that key is also
    /// unset. A set value replaces that ceiling for sessions whose grant names this profile. It
    /// does not change `direct_max_turns`, `subagent_max_turns`, `research_max_turns`, or a goal's
    /// own `max_turns`. `0` is rejected at load, including on a disabled profile. The daemon reads
    /// the value from the live profile table, not from the session grant, so a restart applies it
    /// to sessions that already exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_turns: Option<u32>,
    /// Opaque, pack-parsed overrides. Never interpreted by the config stack.
    #[serde(default = "empty_table")]
    pub overrides: toml::Value,
}

/// One entry in a profile's [`mcps`](SessionProfile::mcps): a whole server, or named tools from it.
///
/// Untagged so the common case is one word and the narrow case is a table:
///
/// ```toml
/// mcps = [
///   "liberado-spider-mcp",                                  # every tool
///   { name = "turbovault", tools = ["read_note"] },         # just this one
/// ]
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpGrant {
    /// Every tool the server exposes — [`Capability::ExecuteMcp`](liberado_common::Capability::ExecuteMcp).
    Whole(String),
    /// Only the named tools — one
    /// [`Capability::ExecuteTool`](liberado_common::Capability::ExecuteTool) each.
    Narrowed { name: String, tools: Vec<String> },
}

impl McpGrant {
    /// The server this entry concerns, either way.
    pub fn mcp_name(&self) -> &str {
        match self {
            McpGrant::Whole(name) => name,
            McpGrant::Narrowed { name, .. } => name,
        }
    }
}

/// An empty TOML table — `toml::Value` has no `Default`, and "no overrides" must deserialize to an
/// empty table (not a null) so packs can parse it uniformly.
pub(crate) fn empty_table() -> toml::Value {
    toml::Value::Table(toml::map::Map::new())
}

impl SessionProfile {
    /// A named, enabled profile with nothing else set — the base for building one field by field.
    ///
    /// Exists so adding an optional field does not touch every construction site, which is most of
    /// why this struct is easy to extend at all.
    pub fn empty(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            enabled: true,
            domain: None,
            description: None,
            component: None,
            ceiling: None,
            read: Vec::new(),
            write: Vec::new(),
            mcps: Vec::new(),
            delegation: None,
            workspace: true,
            model: None,
            provider: None,
            prompt_append: None,
            max_idle_secs: None,
            max_turns: None,
            overrides: empty_table(),
        }
    }

    /// The capability grant key this profile resolves to — `component` when set, else `name`.
    ///
    /// Only meaningful for a profile that declares no authority of its own; see
    /// [`declares_authority`](Self::declares_authority).
    pub fn component_key(&self) -> &str {
        self.component.as_deref().unwrap_or(&self.name)
    }

    /// Whether this profile states its own authority instead of borrowing a component's.
    ///
    /// The switch between the two shapes. A profile that declares nothing behaves exactly as before
    /// profiles could declare anything: its authority is `capabilities_for(component_key())`.
    pub fn declares_authority(&self) -> bool {
        !self.mcps.is_empty() || !self.read.is_empty() || !self.write.is_empty()
    }

    /// The capability set this profile declares, before any [`ceiling`](Self::ceiling) is applied.
    ///
    /// Zones are named bare and become vault zones — the same reading `policy.toml`'s
    /// `{ Read = { Vault = "Work" } }` has, without making a profile spell out the wrapper.
    pub fn declared_capabilities(&self) -> CapabilitySet {
        let mut set = CapabilitySet::empty();
        for zone in &self.read {
            set.grant(Capability::Read(Zone::vault(zone)));
        }
        for zone in &self.write {
            set.grant(Capability::Write(Zone::vault(zone)));
        }
        for entry in &self.mcps {
            match entry {
                McpGrant::Whole(name) => set.grant(Capability::ExecuteMcp(name.clone())),
                McpGrant::Narrowed { name, tools } => {
                    for tool in tools {
                        set.grant(Capability::ExecuteTool(format!("{name}:{tool}")));
                    }
                }
            }
        }
        set
    }
}
