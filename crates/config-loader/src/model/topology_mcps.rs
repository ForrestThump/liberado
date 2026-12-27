//! External webhook hooks and `[[mcps]]` transport / zone declarations.

use std::path::{Path, PathBuf};

use liberado_common::Consequence;
use serde::{Deserialize, Serialize};

#[cfg(doc)]
use super::CronSchedule;
use super::default_true;

/// A configured external webhook hook: wiring only (Decision 14) — `liberado-server` resolves
/// `secret_ref` from the environment and registers `POST /api/hooks/{name}` for each enabled entry.
/// `goal` mirrors [`CronSchedule::goal`]'s role exactly (cron is a *temporal* hook; this is a
/// *network-triggered* one) — the caller's optional request body only adds runtime context, it
/// never replaces the configured goal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Env var holding this hook's shared secret (`X-Liberado-Hook-Secret` header) — never the
    /// secret itself (Decision 10). Each hook has its own, so leaking one doesn't compromise others.
    pub secret_ref: String,
    /// The goal text dispatched.
    pub goal: String,
    /// Which named pool (Decision 18 checkpoint #3) handles this hook's trigger — see
    /// [`CronSchedule::pool`]'s doc comment; identical semantics.
    #[serde(default)]
    pub pool: Option<String>,
    /// Optional `[[session_profiles]]` hat for this hook (same E7 semantics as
    /// [`CronSchedule::profile`]). When set, the reaction session resolves its grant from the
    /// profile; when `None`, the pool grant applies (today's behaviour).
    ///
    /// Hooks and schedules are the same reactive pipeline with different triggers; leaving profiles
    /// only on schedules left network triggers as a second class of authority. A conformance probe
    /// (or any hook whose tool surface is known) needs this to stay inside a narrow grant.
    #[serde(default)]
    pub profile: Option<String>,
}

/// A wired MCP server: how it's reached, plus the routing description and risk classification the
/// dispatcher needs. Description and consequence are REQUIRED — declaring an MCP means rating it.
/// (Liberado owns risk classification; MCPs don't declare their own risk, and `Consequence::default()`
/// is the *unsafe* `ReadOnly`, so we never let it default silently.)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpConfig {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Short description the dispatcher routes over.
    pub description: String,
    /// Our reversibility/externality rating; the consequence guard gates on it.
    pub consequence: Consequence,
    /// How the runtime actually reaches this server. Same source (`topology.mcps`) drives both the
    /// dispatcher catalog and the connection, so a name routed to is a name we can connect to.
    pub transport: McpTransport,
    /// Default target zone for this MCP's write tools — a tool not named in `tools` below inherits
    /// this. Use it for a **fixed-zone** MCP (every tool lands in the same place).
    ///
    /// Zone declaration used to be *opt-in*, and this comment used to say so approvingly. That was
    /// the bug (F1): opting in was the safe choice, nobody took it, and so `resolve_zone` returned
    /// `None` for every tool of every MCP — leaving both the capability guard and the
    /// zone-write-class guard permanently inert. A guard that is off by default is not a guard.
    ///
    /// A non-`read_only` MCP must now declare one of `default_zone`, `zone_from_arg` +
    /// `write_tools`, or `writes_vault = false`, and validation refuses to boot otherwise.
    #[serde(default)]
    pub default_zone: Option<String>,
    /// Per-tool overrides. A tool named here uses its own `zone` instead of inheriting
    /// `default_zone` — including explicitly overriding to "not a zone write" by leaving `zone`
    /// unset, for the one read tool in an otherwise all-write MCP. A tool *not* named here always
    /// inherits `default_zone` (which may itself be `None`).
    #[serde(default)]
    pub tools: Vec<ToolImpact>,
    /// **Path-addressed MCPs only** (TurboVault): the argument whose leading path segment names the
    /// zone this call writes to — e.g. `zone_from_arg = "path"`, so `write_note(path =
    /// "decisions/x.md")` resolves to zone `decisions`.
    ///
    /// A fixed `default_zone` cannot describe such an MCP: one `write_note` can land in any zone,
    /// so declaring a single zone would authorize writes to *every* zone under one capability.
    #[serde(default)]
    pub zone_from_arg: Option<String>,
    /// **Path-addressed MCPs only**: which of this MCP's tools actually write. Everything not named
    /// here is a read. Required alongside `zone_from_arg`, because a path argument alone cannot
    /// tell `read_note` from `write_note` — both have one.
    #[serde(default)]
    pub write_tools: Vec<String>,
    /// **Path-addressed MCPs only**: tools that are explicitly **read-only** — the
    /// complement of `write_tools`. Most path-addressed MCPs grow new tools over time (e.g.
    /// turbovault upgrades add `edit_note`), and `write_tools` is a *deny* list ("only these
    /// names write"). Without an explicit read list, the runtime previously collapsed an
    /// undeclared tool to `NotAWrite` (the `write_tools`-as-deny-list semantics), which is the
    /// 2026-10-11 bug: a tool the operator forgot to add wrote silently. The new shape is
    /// *every* tool on a path-addressed MCP must appear in exactly one of `write_tools`,
    /// `read_tools`, or `vault_wide_writes`; tools in **none** of the three are refused at the
    /// runtime gate with an actionable error message. The change shifts the operator's mental
    /// model from "list what writes" to "classify every tool"; the failing case is now refused,
    /// not silently passed.
    #[serde(default)]
    pub read_tools: Vec<String>,
    /// **Path-addressed MCPs only**: tools that mutate vault-wide state without a single
    /// target zone — `begin_fanout` / `commit_fanout` / `abandon_fanout`,
    /// `set_active_vault`, `vector_reindex`, and similar. The runtime treats a vault-wide tool
    /// as needing the **explicit** vault-wide marker grant
    /// `Write(Vault("vault-wide-any"))` — `Write(Vault("Tasks"))` authorises rearranging Tasks,
    /// not switching the active vault for every concurrent session. A read-only session cannot
    /// start a fanout; a session that has any `Write(Zone)` *but not the marker* also cannot.
    /// The marker is exactly what the four-button permission request writes to the grant when
    /// the human picks Once / Session / Everywhere.
    #[serde(default)]
    pub vault_wide_writes: Vec<String>,
    /// **Path-addressed MCPs only**: tools the runtime ALWAYS refuses for chat/agent
    /// sessions, regardless of grants. Reserved for admin-only operations like
    /// `set_active_vault` that affect every concurrent session, not just the caller's — the
    /// runtime returns `Err` (hard deny, no permission card) because there is no single human
    /// to ask. The operator invokes admin tools directly via the daemon config or hand-shell,
    /// never through an LLM-issued tool call. Bundled-default classifications for known MCPs
    /// (`turbovault`'s `set_active_vault`) populate this list automatically when the operator's
    /// config is silent — see `liberado_common::apply_bundled_classifications`.
    #[serde(default)]
    pub admin_tools: Vec<String>,
    /// **Path-addressed MCPs only**: per-tool override of the path-argument name. Most
    /// path-addressed tools carry a single `path` arg (the MCP's `zone_from_arg`); a handful
    /// name their path arg differently, and `move_note` / `move_file` carry two paths
    /// (`from`, `to`) that BOTH must be resolved to zones (the runtime authorises the write
    /// only when EVERY listed zone is in the grant). A tool NOT in this map uses
    /// `zone_from_arg` for its single path arg. Keys MUST be a subset of `write_tools`;
    /// config validation refuses to boot otherwise. Values are the **ordered** list of arg
    /// names the runtime should resolve — `["from", "to"]` matches the source/destination
    /// shape of `move_*`; `["directory"]` matches `generate_index` / `append_log_entry`;
    /// `["file_path"]` matches `create_from_template`; `["output"]` matches `visualize`.
    /// An optional path arg (e.g. `append_log_entry(directory)`) returns `Undeterminable`
    /// at runtime when absent — the operator must classify the no-path case explicitly.
    #[serde(default)]
    pub write_path_args: std::collections::BTreeMap<String, Vec<String>>,
    /// Set `false` to declare "this MCP has effects, but none of them are **vault zone** writes" —
    /// a PDF tool that writes files, a memory MCP that writes its own store.
    ///
    /// This exists so the opt-out is a **statement**, not a silence. An MCP that simply said nothing
    /// about zones is what F1 was: the guard resolved no zone, so it never fired, and nobody
    /// noticed for months. A non-`read_only` MCP must now either say where its vault writes land or
    /// say that it makes none — and validation refuses to boot until it does.
    ///
    /// Trust boundary, stated plainly: an MCP that declares `writes_vault = false` and then writes
    /// the vault anyway defeats this. That is a human asserting something false in config, which is
    /// a different (and much more visible) problem from a default that quietly protects nothing.
    #[serde(default)]
    pub writes_vault: Option<bool>,
}

/// One tool's zone-write override within its owning [`McpConfig`] — see `McpConfig::default_zone`
/// and `McpConfig::tools` for when this is needed vs. when a plain `default_zone` alone suffices.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolImpact {
    /// Bare tool name (no `"<mcp>:"` prefix — implied by the owning `McpConfig`).
    pub name: String,
    /// Target zone this specific tool writes to, overriding the MCP's `default_zone`. Omit (or
    /// set to `None`) to explicitly declare this one tool as NOT a zone write, even when the
    /// MCP's other tools are.
    #[serde(default)]
    pub zone: Option<String>,
}

/// Resolve the target zone for a specific tool call, given its owning MCP's config and the tool's
/// bare name (no `"<mcp>:"` prefix). `None` means "not a zone-write concern" — a declared read, or
/// an MCP that hasn't opted into zone tracking at all — distinct from "a write whose zone is
/// unknown," which callers should treat conservatively (the zone-write-class guard's fail-safe
/// default for an unresolvable-but-real write) rather than silently skip.
///
/// Deliberately a static, per-tool *declaration* (like `consequence` already is), not per-call
/// argument introspection: a tool call's `args` aren't parsed here at all. The tradeoff this
/// accepts is real — a single generic `vault:write(path)` tool that can target any zone depending
/// on its arguments can't be discriminated by this alone; an MCP author who needs that must expose
/// distinct per-zone tool names (`vault:write_tasks`, `vault:write_reviews`, ...) instead of one
/// generic multi-zone tool, if per-zone gating actually matters for it. Chosen for simplicity and
/// consistency with the rest of the config surface over the added complexity (and MCP-argument-
/// shape coupling) of dynamic resolution; revisit only if a real MCP's shape can't be expressed
/// this way in practice.
pub fn resolve_declared_zone(mcp: &McpConfig, bare_tool_name: &str) -> Option<String> {
    match mcp.tools.iter().find(|t| t.name == bare_tool_name) {
        Some(tool) => tool.zone.clone(),
        None => mcp.default_zone.clone(),
    }
}

/// How to reach an MCP server. Stdio spawns a child process; Http connects to a URL (Decision 3);
/// Managed spawns a child process too, but at a binary path resolved by convention (see
/// [`managed_binary_path`]) instead of a literal `command` — for MCPs built and installed by
/// `liberado-mcp-forge` from a git URL, so the binary's location doesn't need hand-editing into
/// `topology.toml` every time it's rebuilt.
/// Adjacently tagged so the variant key is a plain `kind` field — that round-trips cleanly through
/// TOML inline tables (`transport = { kind = "stdio", command = "npx", args = [...] }`), which an
/// internally-tagged enum does not.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
    },
    Http {
        url: String,
    },
    Managed,
    /// Runs the MCP server inside a container instead of directly as a host child process —
    /// isolation for a less-trusted or freshly-scaffolded MCP (e.g. one `riggers` just produced,
    /// not yet human-reviewed). Reuses the exact same `StdioConnector`/`ChildProcessTransport`
    /// machinery as [`McpTransport::Stdio`]: MCP-over-stdio doesn't care whether the child process
    /// is a bare binary or `docker run -i --rm image ...`, both are just a piped stdin/stdout
    /// process. `command: None` means "use the image's own `CMD`/`ENTRYPOINT`."
    Docker {
        image: String,
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        args: Vec<String>,
        /// Docker CLI format: `"host:container"` or `"host:container:ro"`. Host paths need
        /// forward slashes even on Windows (Docker Desktop's WSL2 backend requirement).
        #[serde(default)]
        volumes: Vec<String>,
        /// Docker CLI format: `"KEY=value"`, or a bare `"KEY"` to pass its value through from the
        /// host's own environment — the way to reach a container without a secret ever touching
        /// `topology.toml` (Decision 10).
        #[serde(default)]
        env: Vec<String>,
    },
}

/// Where `liberado-mcp-forge` installs a managed MCP's binary (`cargo install --root
/// <install_dir>/<name>`), and where [`McpTransport::Managed`] resolution looks for it at
/// connect-time. Single source of truth shared by both, so the two can never drift — `name` is
/// the owning [`McpConfig::name`], not a separate field, so there's nothing to keep in sync.
pub fn managed_binary_path(install_dir: &Path, name: &str) -> PathBuf {
    install_dir
        .join(name)
        .join("bin")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
