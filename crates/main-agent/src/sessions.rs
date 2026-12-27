//! Persistence orchestration for chat: turns a stateless HTTP/TUI front into durable, session-keyed
//! conversations backed by a [`ConversationStore`].
//!
//! This is the one code path every chat host shares (the web server today, a TUI-hosting daemon
//! later), which is why it lives here and not in any server. The host stays a thin adapter — it
//! resolves a session id and calls [`ChatSessions::turn`] / [`turn_stream`](ChatSessions::turn_stream).
//!
//! Two properties make this safe without an in-memory cache:
//!
//! * **The store is the source of truth.** Every turn rehydrates the conversation from the store
//!   (the server holds no conversation state), so any host instance over the same store sees the
//!   same history — horizontal scaling and process restarts are free.
//! * **A turn's *reply* persists only on success.** The assistant/tool tail is written *after* the
//!   turn returns `Ok`, so a cancelled or errored turn leaves no partial answer. The in-memory
//!   [`Conversation`] already rolls a dropped streaming turn back to a clean history; pairing that
//!   with append-on-success means the store can never hold a half-finished turn (e.g. an assistant
//!   `tool_calls` with no results).
//!
//!   **The user's own message is the exception, and is written before the turn runs.** It used to be
//!   part of the same all-or-nothing tail, which meant an abandoned turn discarded the one thing in
//!   the exchange nobody can reproduce — what the person typed. A lone user message cannot create
//!   the incoherence this rule guards against; it is simply an unanswered question. See
//!   [`ChatSessions::persist_user_message`].
//!
//!   **A failed turn also writes one short error note.** The note is not an assistant tool tail.
//!   A model rejection names the profile and the model. Every other class is a fixed sentence,
//!   so a reload can show the failure without the raw provider error.
//!
//! We depend on the [`ConversationStore`] *trait*, never a concrete store: the composition root
//! injects the engine (JSONL today, SQLite/Postgres later) so it stays swappable.
//!
//! # Slice 2 — runtime safety guards
//!
//! Each turn surfaces the full **capability-scoped** tool set: the runtime is wrapped in a
//! [`ScopedRuntime`] (limiting the model's visible tools to the granted MCPs) and a
//! [`RiskGatedToolRuntime`] (capability / consequence / magnitude checks). The model sees every
//! granted tool regardless of how the message is phrased — robust, with no missed requests. (An
//! earlier verb-keyword advisor was removed because it silently dropped legitimate requests phrased
//! without a listed verb, e.g. "what's on my calendar?".)
//!
//! # Dispatch routing
//!
//! When `with_dispatch` is attached, a **delegating** turn is classified by a
//! [`Dispatcher`] *before* any execution happens — closing the gap where chat used to drive the
//! executor directly, bypassing the guard pipeline and sub-delegation entirely. The four
//! `DispatchAction` outcomes are handled asymmetrically, deliberately: `ExecuteDirect` (the common
//! case) falls straight through into the existing streaming `Conversation::turn`/`turn_stream`
//! path — zero change to today's token-by-token UX, now just gated on the dispatcher's approval.
//! `Clarify`, `Propose`, and `DispatchSubagent` all start a hosted background session on the
//! [`GoalSessionHub`] (one-execution-engine E4) and await its terminal summary — same blocking
//! shape as the old `Orchestrator::run` path, but through the one engine. `with_dispatch` takes a
//! classifier; `with_goal_hub` is what makes non-`ExecuteDirect` (and face-agent `delegate`) work.
//!
//! A `delegation = false` profile must not enter that classifier. Clarify is hosted unattended
//! and cannot talk to this chat (budget-bot, 2026-09-12). Direct profiles drive granted tools.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use liberado_agent_workspace::WorkspaceSettings;
use liberado_common::{
    Capability, CapabilityCatalog, CapabilitySet, Consequence, DispatchAction, McpDescriptor,
    ProposalSigner, RiskWaiverSet, UserTimezone, UtcStamp, WriteClass, mcp_of,
};
use liberado_conversation_store::{
    AgentProfiles, Author, ConversationHeader, ConversationStore, MessageNode, NewNode, StoreError,
    Ulid,
};
use liberado_dispatcher::{DispatchRequest, Dispatcher};
#[cfg(doc)]
use liberado_executor::RiskGatedToolRuntime;
use liberado_executor::{AgentEvent, DecoratingRuntime, ExecError, Executor, ToolRuntime};
use liberado_mcp::ScopedRuntime;
use liberado_provider::{Message, Provider, Role};
use liberado_session::{DomainHint, GoalSessionHub, GoalSpec, SessionGrant, SessionOrigin};

#[path = "sessions/agent_hooks.rs"]
mod agent_hooks;
#[path = "sessions/agent_profiles.rs"]
mod agent_profiles;
#[path = "sessions/automation_editor.rs"]
mod automation_editor;
#[path = "sessions/cancel_cascade.rs"]
mod cancel_cascade;
pub use automation_editor::{AUTOMATION_EDITOR_OPENER, EditorTarget};
#[path = "sessions/agent_spawn.rs"]
mod agent_spawn;
#[path = "sessions/approval.rs"]
mod approval;
#[path = "sessions/face_gate.rs"]
mod face_gate;
#[path = "sessions/pending_choice.rs"]
mod pending_choice;
mod profile_budget;
pub use profile_budget::ceilings_for_live_names;
mod provider_route;
#[path = "sessions/reasoning_stamp.rs"]
mod reasoning_stamp;
#[path = "sessions/surface_mode.rs"]
mod surface_mode;
#[path = "sessions/turn_clock.rs"]
mod turn_clock;
#[path = "sessions/turn_failure.rs"]
mod turn_failure;
pub use turn_failure::{TURN_ERROR_AUTHOR, public_failure_text, public_turn_failure};
#[path = "sessions/search_scope.rs"]
mod search_scope;
#[path = "sessions/turn_settings.rs"]
mod turn_settings;
#[path = "sessions_waivers.rs"]
mod waivers;
#[path = "sessions/workspace.rs"]
mod workspace;
use thiserror::Error;
#[path = "sessions/in_flight.rs"]
mod in_flight;
#[path = "sessions/persistence.rs"]
mod persistence;
#[path = "sessions/surfacing_runtime.rs"]
mod surfacing_runtime;

pub use in_flight::RunningTurn;
use persistence::tail_after_user;
use surfacing_runtime::DispatchOutcome;
#[cfg(test)]
use surfacing_runtime::NoToolsRuntime;
use tokio::sync::broadcast;
use tokio::sync::mpsc::Sender;
use turn_settings::TurnSettings;

use crate::compaction::{
    self, COMPACTION_AUTHOR, COMPACTION_TAIL_AUTHOR, CompactionConfig, CompactionTriggerTable,
};
use crate::face::DispatchBridge;
use crate::{Conversation, DEFAULT_SYSTEM_PROMPT};

/// Max display length for the cheap first-line default title (UTF-8 chars).
const DEFAULT_TITLE_MAX_CHARS: usize = 72;

/// [`Author::Named`] identity of the note recording a session-profile switch.
///
/// Named rather than `Author::System` because a `system` node in this store is the face agent's
/// prompt, and every reader drops those — the WebUI's history filter most visibly. A switch the
/// human cannot see in the thread is not meaningfully recorded.
pub const PROFILE_AUTHOR: &str = "profile";

/// What the face agent's reply collapses to when its turn deferred a decision to the human
/// out-of-band (Gap 2). The interactive proposal/permission notification is the real message;
/// this is a tiny pointer at it so the thread doesn't read as a hang.
const DEFERRED_REPLY_MARKER: &str = "⏳ waiting on your tap ↑";

/// If `deferral` was raised during the turn, replace the face agent's now-redundant reply with the
/// [`DEFERRED_REPLY_MARKER`]; otherwise return `reply` unchanged. See Gap 2 — the out-of-band
/// notification (already sent) is the sole, non-duplicated communication for that decision.
fn collapse_if_deferred(reply: String, deferral: &AtomicBool) -> String {
    if deferral.load(Ordering::Relaxed) {
        DEFERRED_REPLY_MARKER.to_string()
    } else {
        reply
    }
}

/// Cheap default conversation title: first non-empty line of `user_text`, whitespace-collapsed,
/// truncated. Does not call a model.
///
/// Callers only write this when the header title is still `None`. Agents, `PATCH`, and a future
/// `/title` slash command overwrite via [`ChatSessions::set_title`] and must not be clobbered.
pub fn default_conversation_title(user_text: &str) -> String {
    let line = user_text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.is_empty() {
        return String::new();
    }
    let collapsed: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= DEFAULT_TITLE_MAX_CHARS {
        return collapsed;
    }
    let mut out: String = collapsed
        .chars()
        .take(DEFAULT_TITLE_MAX_CHARS.saturating_sub(1))
        .collect();
    out.push('…');
    out
}

/// What can go wrong running a persisted turn: the agent loop failed, or the store did. Both are
/// transparent — the caller sees the underlying cause, not a wrapper.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error(transparent)]
    Exec(#[from] ExecError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The result type shared by every [`ChatSessions`] operation.
pub type SessionResult<T> = Result<T, SessionError>;

/// Durable, session-keyed chat over a [`ConversationStore`]. One per host; cheap to share behind an
/// `Arc`. Holds no conversation state — each turn rehydrates from the store and persists its tail on
/// success.
///
/// When guard configuration is attached (via `with_guards`), each turn applies
/// the tool-advisor to select relevant MCPs and wraps the runtime in safety guards.
pub struct ChatSessions {
    store: Arc<dyn ConversationStore>,
    executor: Executor,
    runtime: Arc<dyn ToolRuntime>,
    system_prompt: String,
    /// Per-session turn serialization — one turn at a time per conversation.
    locks: Mutex<HashMap<Ulid, Arc<tokio::sync::Mutex<()>>>>,
    /// Model picks made for a conversation that has not run a turn since. Deliberately not durable:
    /// the pick's permanent home is the user node it stamps, and this holds it only for the gap
    /// between choosing and sending. See [`select_model`](Self::select_model).
    pending_models: Mutex<HashMap<Ulid, String>>,
    /// Turns currently in flight, keyed by conversation.
    ///
    /// This entry is the whole of "a turn outlives the connection watching it": the task is spawned
    /// detached and owned here, so dropping an HTTP response no longer touches it. Clients attach by
    /// subscribing; the last one leaving changes nothing.
    running: Mutex<HashMap<Ulid, Arc<RunningTurn>>>,

    // ── Slice 2: runtime safety guards ──────────────────────────────────────
    /// `(mcp_name, consequence)` pairs for RiskGatedToolRuntime consequence gating.
    consequences: Vec<(String, Consequence)>,
    /// MCP descriptors (zone declarations) for RiskGatedToolRuntime's zone-write-class gating.
    zone_catalog: Vec<McpDescriptor>,
    /// Live catalog for hot-reload-safe consequence/zone lookups (preferred over snapshots).
    live_catalog: Option<Arc<CapabilityCatalog>>,
    /// `(zone, write_class)` pairs from `Policy.zones` for the same check.
    zone_write_classes: Vec<(String, WriteClass)>,
    /// Declarative risk waivers from `policy.toml`. Passed through to the dispatcher pre-flight
    /// magnitude guard and every runtime gate built here.
    risk_waivers: RiskWaiverSet,
    /// Profile name → private file tools. Empty means "use the stored grant".
    /// The host fills this from `[[session_profiles]]` at boot.
    profile_workspaces: Mutex<HashMap<String, bool>>,
    /// Process-wide capability grant. An unprofiled session inherits it
    /// ([`Self::default_turn_settings`]). A profiled session's risk gate uses that
    /// session's grant ([`Self::gate_with_session_grant`]), not this field.
    capabilities: CapabilitySet,
    /// The vault's `proposals/` directory — a `proposals/` subdirectory under this holds proposal
    /// files (matches the daemon's own `PROPOSALS_DIR` convention, see `RiskGatedToolRuntime`'s
    /// doc comment for why this is vault-rooted, not a data-dir path).
    proposals_dir: PathBuf,
    /// Signs every proposal this session writes (dispatcher-originated and runtime-gated alike) so
    /// the daemon can detect tampering before approving one.
    signer: ProposalSigner,

    // ── Dispatch routing ─────────────────────────────────────────────────────
    /// When present, every turn is classified before execution. See the module docs.
    dispatcher: Option<Arc<Dispatcher>>,
    /// The MCP catalog the dispatcher's classifier chooses from — the same shared, live catalog
    /// the daemon's reactive path and the server's API read, snapshotted fresh per dispatch call
    /// rather than frozen at construction.
    dispatch_catalog: Arc<CapabilityCatalog>,
    /// The one execution engine — hosts non-`ExecuteDirect` pre-turn work and face-agent `delegate`.
    goals: Option<Arc<GoalSessionHub>>,
    /// Capability ceiling for the dispatcher/worker path (`policy` component `"dispatcher"`).
    /// When unset, falls back to the main-agent `capabilities` (legacy).
    dispatcher_capabilities: CapabilitySet,
    /// Face-agent mode: main agent sees `delegate` (+ optional main-agent MCP grants), not a
    /// pre-turn fleet of tools. Off by default in unit tests; production enables via config.
    delegation_mode: bool,
    /// Shared bridge for the face agent's `delegate` tool (when hub + delegation_mode).
    face_bridge: Option<Arc<DispatchBridge>>,
    /// Profile→grant resolver for privileged `create_agent` (wired from Config at boot).
    profile_resolver: Option<agent_spawn::ProfileGrantResolver>,
    /// Profile→`policy.toml` component resolver (wired from Config at boot). Names the component
    /// an `Everywhere` approval of this chat's permission request widens.
    profile_components: Option<approval::ProfileComponentResolver>,
    /// Weak self after `Arc::new` so face tools can call `create_with_grant`.
    self_handle: std::sync::OnceLock<std::sync::Weak<ChatSessions>>,
    /// Automatic context compaction (CH3) — config + the provider that writes summaries.
    /// `None` = never compact (tests, and hosts that never wired it).
    compaction: Option<CompactionEngine>,
    /// CAS1: chat-surface agent_profiles (default set; tunable via `with_agent_profiles`).
    agent_profiles: AgentProfiles,
    /// Live profile name → provider. Empty means every turn uses `executor`'s provider.
    profile_providers: provider_route::ProfileProviderTable,
    /// Face turn ceiling by profile name. Empty means every chat uses the executor's budget.
    profile_max_turns: Mutex<HashMap<String, u32>>,
    /// Private file workspace. Absent in tests, so they do not grow a shared directory.
    agent_workspace: Option<WorkspaceSettings>,
    /// Operator timezone used to stamp wall-clock context onto the model-visible copy of every
    /// turn. `None` = the raw user message reaches the model unchanged — the path every existing
    /// test asserts on. See `sessions/turn_clock.rs` for the framing details.
    user_timezone: Option<UserTimezone>,
    /// Sticky Telegram id and the scope-button sender. Filled after this value is inside an `Arc`.
    approval_hooks: approval::ApprovalHooks,
    /// `list_schedules` for the Automation Editor. Absent unless boot wires it.
    schedule_list: Option<automation_editor::ScheduleList>,
    /// Code-computed timing appended to a schedule-edit tool result.
    schedule_facts: Option<automation_editor::ScheduleFacts>,
    /// Pre-turn tool & skill relevance surfacer (Gemini Decision 2 + local keyword fallback).
    tool_surfacer: Option<Arc<dyn crate::surfacing::ToolSurfacer>>,
    /// Controls pre-turn tool/skill surfacing thresholds and caps.
    surfacing_policy: crate::surfacing::SurfacingPolicy,
    /// Directories scanned for personal Markdown skills (`SKILL.md` / `*.md`).
    skill_dirs: Vec<PathBuf>,
    /// Optional in-memory skills catalog (tests / explicit wiring).
    skills_override: Option<Arc<crate::skills::SkillCatalog>>,
    /// Live ~2 KB working-memory provider (wired once `LifeService` boots).
    working_memory: std::sync::OnceLock<Arc<dyn crate::working_memory::WorkingMemoryProvider>>,
}

/// The moving parts of automatic compaction: the tunables, plus the provider used for the one
/// summarization completion per compaction. Production uses the chat face's own provider; there is
/// no separate summarizer role.
///
/// Thresholds live in [`CompactionTriggerTable`] under a mutex: the **default** entry is updated
/// on daemon-wide face-model hot-swap ([`ChatSessions::set_compaction_trigger_tokens`]); per-model
/// entries are fixed at wiring time so a global resync cannot retune a conversation that pinned
/// its own model.
/// Whether resolving a conversation's model should take the pending pick (a real turn, which makes
/// the choice durable) or leave it alone (a query about what the next turn would do).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsumePending {
    Yes,
    No,
}

struct CompactionEngine {
    config: CompactionConfig,
    /// Live table: default + per-model absolutes. See [`CompactionTriggerTable::for_model`].
    triggers: std::sync::Mutex<CompactionTriggerTable>,
    provider: Arc<dyn Provider>,
}

impl ChatSessions {
    /// Build over an injected store, executor, and tool runtime, using [`DEFAULT_SYSTEM_PROMPT`].
    /// No safety guards are attached by default — call [`with_guards`](Self::with_guards) to enable
    /// the tool-advisor and RiskGatedToolRuntime for every turn.
    pub fn new(
        store: Arc<dyn ConversationStore>,
        executor: Executor,
        runtime: Arc<dyn ToolRuntime>,
    ) -> Self {
        Self {
            store,
            executor,
            runtime,
            system_prompt: DEFAULT_SYSTEM_PROMPT.to_string(),
            locks: Mutex::new(HashMap::new()),
            pending_models: Mutex::new(HashMap::new()),
            running: Mutex::new(HashMap::new()),
            consequences: Vec::new(),
            zone_catalog: Vec::new(),
            live_catalog: None,
            zone_write_classes: Vec::new(),
            risk_waivers: RiskWaiverSet::empty(),
            capabilities: CapabilitySet::empty(),
            proposals_dir: PathBuf::new(),
            signer: ProposalSigner::random(),
            dispatcher: None,
            dispatch_catalog: Arc::new(CapabilityCatalog::new()),
            goals: None,
            dispatcher_capabilities: CapabilitySet::empty(),
            delegation_mode: false,
            face_bridge: None,
            profile_resolver: None,
            profile_components: None,
            self_handle: std::sync::OnceLock::new(),
            compaction: None,
            agent_profiles: AgentProfiles::default(),
            profile_providers: provider_route::ProfileProviderTable::default(),
            profile_max_turns: Mutex::new(HashMap::new()),
            profile_workspaces: Mutex::new(HashMap::new()),
            agent_workspace: None,
            user_timezone: None,
            approval_hooks: approval::ApprovalHooks::new(),
            schedule_list: None,
            schedule_facts: None,
            tool_surfacer: None,
            surfacing_policy: crate::surfacing::SurfacingPolicy::default(),
            skill_dirs: Vec::new(),
            skills_override: None,
            working_memory: std::sync::OnceLock::new(),
        }
    }

    /// Attach a pre-turn tool and skill surfacer (e.g. Gemini Decision 2) and its policy.
    pub fn with_tool_surfacer(
        mut self,
        surfacer: Arc<dyn crate::surfacing::ToolSurfacer>,
        policy: crate::surfacing::SurfacingPolicy,
    ) -> Self {
        self.tool_surfacer = Some(surfacer);
        self.surfacing_policy = policy;
        self
    }

    /// Configure local directories scanned for personal Markdown skills on each surfaced turn.
    pub fn with_skill_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.skill_dirs = dirs;
        self
    }

    /// Supply a fixed in-memory personal skills catalog (useful in tests).
    pub fn with_skills(mut self, catalog: Arc<crate::skills::SkillCatalog>) -> Self {
        self.skills_override = Some(catalog);
        self
    }

    /// Attach the live working-memory provider (called once after `LifeService` opens).
    pub fn set_working_memory(
        &self,
        provider: Arc<dyn crate::working_memory::WorkingMemoryProvider>,
    ) {
        let _ = self.working_memory.set(provider);
    }

    /// Enable automatic context compaction (CH3) with `config`; `provider` runs the one
    /// summarization completion per compaction. Per turn, when the estimated size of history +
    /// the incoming message exceeds the **conversation's** resolved trigger (per-model table, else
    /// the daemon default), everything older than the last `keep_recent_turns` user turns is
    /// rolled into a persisted summary marker ([`COMPACTION_AUTHOR`]) and the model-visible
    /// history resumes from it. A failed summary never fails the turn — it runs uncompacted instead.
    pub fn with_compaction(
        mut self,
        config: CompactionConfig,
        provider: Arc<dyn Provider>,
    ) -> Self {
        let triggers = std::sync::Mutex::new(CompactionTriggerTable::from_config(&config));
        self.compaction = Some(CompactionEngine {
            config,
            triggers,
            provider,
        });
        self
    }

    /// Update the **daemon-default** compaction threshold after a face-model hot-swap.
    ///
    /// Only conversations with **no** model of their own observe this value. Conversations that
    /// resolved a per-conversation model keep the absolute from the model table — that is the fix
    /// for the shared-number bug (`resync_compaction_trigger_for_face_model` used to retune every
    /// chat). No-op when compaction was never wired.
    pub fn set_compaction_trigger_tokens(&self, tokens: u32) {
        if let Some(engine) = &self.compaction {
            engine
                .triggers
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .default = tokens;
            tracing::info!(
                trigger_tokens = tokens,
                "chat compaction: default trigger_tokens updated for face model change \
                 (per-conversation models unchanged)"
            );
        }
    }

    /// Current **daemon-default** compaction threshold, if compaction is enabled.
    ///
    /// Prefer [`Self::compaction_trigger_for_session`] when asserting a specific conversation's
    /// effective threshold (default vs pinned model).
    pub fn compaction_trigger_tokens(&self) -> Option<u32> {
        self.compaction.as_ref().map(|engine| {
            engine
                .triggers
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .default
        })
    }

    /// Effective absolute compaction trigger for `session` — same resolution `maybe_compact` uses
    /// (conversation model via pending pick / profile / last-used, then the trigger table).
    ///
    /// Does **not** consume a pending model pick (unlike a real turn). `None` when compaction is
    /// not wired. Drives tests that two conversations on different models must not share one
    /// threshold, and that a daemon-wide resync must not retune a pinned conversation.
    pub async fn compaction_trigger_for_session(&self, session: Ulid) -> Option<u32> {
        let engine = self.compaction.as_ref()?;
        let model = self.peek_turn_model(session).await;
        let table = engine.triggers.lock().unwrap_or_else(|p| p.into_inner());
        Some(table.for_model(model.as_deref()))
    }

    /// Ceiling used for dispatcher classification and delegated worker sessions.
    /// Defaults to the main-agent capability set when never set.
    pub fn with_dispatcher_capabilities(mut self, caps: CapabilitySet) -> Self {
        self.dispatcher_capabilities = caps;
        self.rebuild_face_bridge();
        self
    }

    /// Attach runtime safety guard configuration.
    ///
    /// When configured, each turn:
    /// 1. Scopes the runtime's visible tools to the granted MCPs (capability scoping).
    /// 2. Wraps in [`RiskGatedToolRuntime`] for capability / consequence / magnitude checks.
    ///
    /// # Arguments
    ///
    /// * `consequences` - `(mcp_name, consequence)` pairs for consequence gating.
    /// * `capabilities` - The base capability set for capability checks and tool scoping.
    /// * `proposals_dir` - The vault's `proposals/` directory (`proposals/proposals/<id>.md` under
    ///   it holds proposal files — matches the daemon's own `PROPOSALS_DIR` convention).
    /// * `signer` - Signs every proposal this session writes.
    #[allow(clippy::too_many_arguments)]
    pub fn with_guards(
        mut self,
        consequences: Vec<(String, Consequence)>,
        capabilities: CapabilitySet,
        proposals_dir: PathBuf,
        signer: ProposalSigner,
    ) -> Self {
        self.consequences = consequences;
        self.capabilities = capabilities;
        self.proposals_dir = proposals_dir;
        self.signer = signer;
        self
    }

    /// Attach zone-write-class guard configuration (§6 #2) — optional, and separate from
    /// [`with_guards`](Self::with_guards) so existing callers don't need to change at all; a
    /// session with no zone data attached just never trips the zone-write-class check (every
    /// resolved zone would be looked up against an empty list, but `resolve_zone` itself returns
    /// `None` for every tool anyway when `zone_catalog` is empty, so this is inert, not fail-open).
    ///
    /// * `zone_catalog` - MCP descriptors (zone declarations), e.g. `catalog.descriptors()`.
    /// * `zone_write_classes` - `(zone, write_class)` pairs from `Policy.zones`.
    pub fn with_zone_guards(
        mut self,
        zone_catalog: Vec<McpDescriptor>,
        zone_write_classes: Vec<(String, WriteClass)>,
    ) -> Self {
        self.zone_catalog = zone_catalog;
        self.zone_write_classes = zone_write_classes;
        self
    }

    /// Prefer live catalog lookups in per-turn RiskGated gates (topology MCP hot-reload).
    pub fn with_live_catalog(mut self, catalog: Arc<CapabilityCatalog>) -> Self {
        self.live_catalog = Some(catalog);
        self
    }

    /// Attach pre-turn classification (see the module docs). `catalog` is the shared, live MCP
    /// catalog the classifier chooses from. Non-`ExecuteDirect` outcomes need
    /// [`with_goal_hub`](Self::with_goal_hub) to execute as hosted sessions.
    ///
    /// In **delegation mode** (`with_delegation_mode(true)`), the face agent calls `delegate`
    /// instead of receiving a pre-turn auto-answer; the hub session uses **dispatcher** capability
    /// ceilings so specialist MCPs are reachable without polluting chat tool lists.
    pub fn with_dispatch(
        mut self,
        dispatcher: Dispatcher,
        catalog: Arc<CapabilityCatalog>,
    ) -> Self {
        self.dispatcher = Some(Arc::new(dispatcher));
        self.dispatch_catalog = catalog;
        self.rebuild_face_bridge();
        self
    }

    fn rebuild_face_bridge(&mut self) {
        if !self.delegation_mode {
            self.face_bridge = None;
            return;
        }
        let Some(hub) = self.goals.clone() else {
            self.face_bridge = None;
            return;
        };
        let dispatcher_caps = if self.dispatcher_capabilities.capabilities.is_empty() {
            self.capabilities.clone()
        } else {
            self.dispatcher_capabilities.clone()
        };
        self.face_bridge = Some(Arc::new(DispatchBridge {
            hub,
            dispatcher_capabilities: dispatcher_caps,
        }));
    }

    /// Create a new conversation, writing the system prompt as its root node, and return its id.
    /// Persisting the prompt as the root (rather than re-injecting it on load) keeps the store the
    /// single source of truth for the whole history, system prompt included.
    pub async fn create(&self, title: Option<String>) -> SessionResult<Ulid> {
        self.create_conversation(
            title,
            false,
            liberado_session::Visibility::Foreground,
            SessionGrant::default(),
        )
        .await
    }

    /// Create a conversation running under an already-resolved session profile.
    ///
    /// The grant arrives resolved: turning a profile *name* into capabilities is
    /// `Config::resolve_session_profile`'s job, and it fails closed on an unknown or disabled name,
    /// so a typo can never reach here as "no profile" (which would silently mean the default grant).
    pub async fn create_with_grant(
        &self,
        title: Option<String>,
        grant: SessionGrant,
    ) -> SessionResult<Ulid> {
        self.create_conversation(
            title,
            false,
            liberado_session::Visibility::Foreground,
            grant,
        )
        .await
    }

    /// Create a **background** conversation: durable, but filtered out of the sidebar the way
    /// cron/hook sessions are. Used by the live conformance suite and any other machinery that must
    /// not reintroduce sidebar pollution.
    pub async fn create_background(
        &self,
        title: Option<String>,
        grant: SessionGrant,
    ) -> SessionResult<Ulid> {
        self.create_conversation(
            title,
            false,
            liberado_session::Visibility::Background,
            grant,
        )
        .await
    }

    /// Create an **incognito** conversation: RAM only, never written to disk, never listed.
    ///
    /// Its own method rather than a `bool` on [`create`](Self::create) because ephemerality is not a
    /// tuning knob — it is a promise to the person typing, and a call site should have to say the
    /// word. (It also leaves the thirty-odd existing `create(None)` calls saying exactly what they
    /// already meant.)
    ///
    /// Note what this does *not* cover: the turn's **side effects**. A tool the agent calls during an
    /// incognito chat still writes what it writes — a vault note, a memory, an audit entry. What is
    /// ephemeral is the transcript, not the consequences.
    pub async fn create_incognito(&self, title: Option<String>) -> SessionResult<Ulid> {
        self.create_conversation(
            title,
            true,
            liberado_session::Visibility::Foreground,
            SessionGrant::default(),
        )
        .await
    }

    /// Switch a conversation onto a different session profile, and record that it happened.
    ///
    /// Two writes, both needed for different reasons:
    ///
    /// 1. **The header** carries the new grant, which is what the next turn reads. Append-only, so
    ///    the previous header lines remain as the record of what ran before.
    /// 2. **A transcript node**, so the switch is visible where the conversation is read and findable
    ///    by `chat-search`. The header is authoritative but invisible — a change of authority the
    ///    human cannot see in the thread is not meaningfully "recorded".
    ///
    /// Takes effect on the **next** turn: the tool runtime is rebuilt per turn from this grant, so an
    /// in-flight turn finishes under the authority it started with rather than changing mid-flight.
    ///
    /// **Human-only by construction, not by check.** This is reachable from a surface endpoint and is
    /// deliberately not registered as a tool anywhere, so no agent can re-authorise its own session.
    /// If you are about to expose it to a model, that is the decision to revisit — not this method.
    pub async fn set_profile(&self, conversation: Ulid, grant: SessionGrant) -> SessionResult<()> {
        let label = grant.profile.clone();
        self.store.set_grant(conversation, grant).await?;

        // `Author::Named`, not `Author::System`: a `system` node in this store is the face agent's
        // prompt, and every reader (the WebUI's history filter, compaction) drops those. A named
        // author keeps the note visible and says who wrote it.
        let parent_leaf = self
            .store
            .leaf_path(conversation, None)
            .await?
            .last()
            .map(|n| n.id);
        let note = match label {
            Some(name) => format!("Session profile: {name}"),
            None => "Session profile cleared — using the default grant.".to_string(),
        };
        self.store
            .append(
                conversation,
                NewNode {
                    parent_id: parent_leaf,
                    author: Author::Named(PROFILE_AUTHOR.into()),
                    message: Message::system(note),
                    model: None,
                    reasoning: None,
                },
            )
            .await?;
        Ok(())
    }

    /// Fold a note into a conversation at its current leaf — the goal-session **return handoff**
    /// (session-focus S4 / D2). When a specialist session spawned from this conversation reaches a
    /// terminal state, its summary is appended here so the main agent can discuss the outcome on the
    /// next turn *without* carrying the whole specialist transcript (the context-efficiency pillar).
    /// Authored as `goal-session` (provenance) with an assistant-role body so it rehydrates as
    /// ordinary conversation context. `NotFound` if the conversation does not exist.
    pub async fn append_note(
        &self,
        conversation: Ulid,
        content: impl Into<String>,
    ) -> SessionResult<()> {
        let parent_leaf = self
            .store
            .leaf_path(conversation, None)
            .await?
            .last()
            .map(|n| n.id);
        self.store
            .append(
                conversation,
                NewNode {
                    parent_id: parent_leaf,
                    author: Author::Named("goal-session".into()),
                    message: Message::assistant(content),
                    model: None,
                    reasoning: None,
                },
            )
            .await?;
        Ok(())
    }

    /// One non-streaming turn: rehydrate, run the agent over the full history, and — on success —
    /// persist the turn's new messages. A failed turn (the `?` short-circuit) persists no *reply*;
    /// the user's own message is already durable by then, deliberately — see
    /// [`persist_user_message`](Self::persist_user_message).
    ///
    /// When guard configuration is attached, the tool-advisor runs before the turn to select
    /// relevant MCPs, and the runtime is wrapped in [`RiskGatedToolRuntime`] for safety checks.
    /// Latency correlation is set for the whole turn (session id) so every inference call made on
    /// this path — face completion, dispatcher, and compaction summarisation — lands under the
    /// conversation in the cost journal. Without this wrap, `MeteredProvider` records `"-"` and
    /// non-streaming HTTP + Telegram turns vanish from per-conversation rollups. Streaming already
    /// had the same wrap in [`spawn_turn`](Self::spawn_turn); both entry points must set it, because
    /// callers (HTTP non-stream, Telegram) invoke this method directly.
    pub async fn turn(&self, session: Ulid, user: &str) -> SessionResult<String> {
        // Task-local: every Provider::complete inside this future inherits the session id.
        // Do not move this into MeteredProvider — the provider must not invent a conversation id.
        liberado_provider::latency::with_correlation(session.to_string(), async {
            let lock = self.session_lock(session);
            let _guard = lock.lock().await;
            self.maybe_seed_default_title(session, user).await?;
            let (nodes, parent_leaf) = self.load(session).await?;

            // Read per turn, not cached: a profile switch mid-conversation takes effect on the next
            // turn, which is the whole of "switchable" — no restart, no reconnect. Resolved *before*
            // compaction and the user node: the compact threshold tracks this conversation's model,
            // and the user node is stamped with the same id.
            let settings = self.turn_settings(session).await;
            // Capture the previous user message's wall-clock *before* `maybe_compact` consumes
            // `nodes` — the gap line is part of the framed current message and must be assembled
            // before any of the nodes are moved. The post-compaction view would have *fresh*
            // `created_at` on tail copies and would lie about the gap; the pre-compaction view
            // is the one whose user timestamps are real.
            let prev_user = turn_clock::previous_user_created_at(&nodes);
            let (mut convo, parent_leaf) = self
                .maybe_compact(session, nodes, parent_leaf, user, settings.model.as_deref())
                .await;
            let before = convo.len();

            // Per turn, so one profile's model or provider cannot retune every other session.
            let executor = self.executor_for_turn(&settings);
            // The concrete id, never `None`: a stamp of "the provider's default" would mean something
            // different on the next read if the default has since changed, which is the drift this
            // whole record exists to remove.
            let turn_model = executor.active_model();

            // Before a single token is spent: whatever happens to this turn, what the human typed
            // survives it. The replies still chain off this node, so ordering is unchanged.
            let parent_leaf = self
                .persist_user_message(session, user, parent_leaf, Some(turn_model.clone()))
                .await?;
            // Resolved once: the prompt the model reads and the tools it is handed must agree, and
            // deciding that twice is how they came apart in the first place.
            let face_agent = self.face_turn(&settings);
            if !face_agent {
                convo.apply_direct_agent_prompt();
                self.inject_working_memory(&mut convo).await;
            }
            convo.apply_prompt_append(settings.prompt_append.as_deref());

            // Frame the model-visible copy of the user's message with the operator's local time
            // (and, when applicable, the gap since their last message). The raw text is what we
            // persisted, titled, dispatched, and stamped above — the framing is a render-time
            // transform, not a new piece of context. `None` `user_timezone` is the explicit no-op
            // path: every existing test asserts on the raw text reaching the model and that path
            // must keep working.
            let now = UtcStamp::now();
            let framed_user = self.frame_user_message(now, prev_user, user);

            let reply = if face_agent {
                let turn_deferral = Arc::new(AtomicBool::new(false));
                let turn_runtime = self.build_face_runtime(
                    user,
                    session,
                    settings.capabilities.clone(),
                    turn_deferral.clone(),
                    &settings,
                );
                // Derived from the runtime the executor is about to be handed, never from a list built
                // beside it — see `Conversation::apply_available_tools`.
                self.state_tool_surface(&mut convo, session, &settings, turn_runtime.as_ref());
                let ran = convo
                    .turn(&executor, turn_runtime.as_ref(), &framed_user)
                    .await;
                let reply = turn_failure::keep_or_record(self, session, ran).await?;
                // Gap 2: if a `delegate` this turn deferred to the human out-of-band (an interactive
                // proposal/permission notification already landed on this surface), collapse the face
                // agent's now-redundant reply to a tiny pointer at that notification.
                collapse_if_deferred(reply, &turn_deferral)
            } else if self.surfacing_active() {
                let base_runtime = self.build_turn_runtime(
                    user,
                    session,
                    &[],
                    &settings.capabilities,
                    settings.profile.as_deref(),
                    settings.workspace,
                );
                let (turn_runtime, skills_block) =
                    self.surface_for_turn(user, &convo, base_runtime).await;
                convo.apply_skills_context(skills_block.as_deref());
                self.state_tool_surface(&mut convo, session, &settings, turn_runtime.as_ref());
                let ran = convo
                    .turn(&executor, turn_runtime.as_ref(), &framed_user)
                    .await;
                turn_failure::keep_or_record(self, session, ran).await?
            } else {
                match self.dispatch_turn(user, &settings).await {
                    DispatchOutcome::Answered(reply) => {
                        convo.answer(user, &reply);
                        reply
                    }
                    DispatchOutcome::Proceed(relevant_mcps) => {
                        let turn_runtime = self.build_turn_runtime(
                            user,
                            session,
                            &relevant_mcps,
                            &settings.capabilities,
                            settings.profile.as_deref(),
                            settings.workspace,
                        );
                        self.state_tool_surface(
                            &mut convo,
                            session,
                            &settings,
                            turn_runtime.as_ref(),
                        );
                        let ran = convo
                            .turn(&executor, turn_runtime.as_ref(), &framed_user)
                            .await;
                        turn_failure::keep_or_record(self, session, ran).await?
                    }
                }
            };
            self.persist_tail(
                session,
                tail_after_user(convo.turn_tail(before)),
                parent_leaf,
                Some(turn_model),
                liberado_executor::take_turn_reasoning(&executor),
            )
            .await?;
            Ok(reply)
        })
        .await
    }

    /// Streaming variant of [`turn`](Self::turn): same rehydrate → run → persist-on-success path,
    /// but emits [`AgentEvent`]s over `events` as the turn runs.
    ///
    /// On cancellation the caller drops this whole future before `persist_tail` runs, so — exactly
    /// as in the non-streaming path — no *reply* is written. The in-memory rollback in
    /// [`Conversation::turn_stream`] keeps the local history clean too.
    ///
    /// The user's message is the deliberate exception: it is written before the turn starts, so
    /// closing the tab mid-answer no longer discards the question. This is the path that made that
    /// necessary — a browser `EventSource` closes when its component unmounts, which switching to
    /// another tab in the WebUI does, and every such turn used to vanish entirely.
    ///
    /// When guard configuration is attached, the tool-advisor runs before the turn to select
    /// relevant MCPs, and the runtime is wrapped in [`RiskGatedToolRuntime`] for safety checks.
    /// Same latency correlation as [`turn`](Self::turn): session id for every inference on this
    /// path (including compaction). [`spawn_turn`](Self::spawn_turn) also wraps; nesting the same
    /// id is harmless and keeps direct `turn_stream` callers attributed if they skip `spawn_turn`.
    pub async fn turn_stream(
        &self,
        session: Ulid,
        user: &str,
        events: &Sender<AgentEvent>,
    ) -> SessionResult<()> {
        liberado_provider::latency::with_correlation(session.to_string(), async {
            let lock = self.session_lock(session);
            let _guard = lock.lock().await;
            self.maybe_seed_default_title(session, user).await?;
            let (nodes, parent_leaf) = self.load(session).await?;
            // Resolved once per turn (pending model is consumed here): compaction and the user-node
            // stamp must agree on the same model.
            let settings = self.turn_settings(session).await;
            // Capture the previous user message's wall-clock *before* `maybe_compact` consumes
            // `nodes`; see `turn` for the same call and the same rationale.
            let prev_user = turn_clock::previous_user_created_at(&nodes);
            let (mut convo, parent_leaf) = self
                .maybe_compact(session, nodes, parent_leaf, user, settings.model.as_deref())
                .await;
            let before = convo.len();

            // Per turn, so one profile's model or provider cannot retune every other session.
            let executor = self.executor_for_turn(&settings);
            let turn_model = executor.active_model();

            // Durable before the first token is streamed — a turn the client abandons still leaves the
            // question behind it, and now the model it was asked of.
            let parent_leaf = self
                .persist_user_message(session, user, parent_leaf, Some(turn_model.clone()))
                .await?;

            let face_agent = self.face_turn(&settings);
            if !face_agent {
                convo.apply_direct_agent_prompt();
                self.inject_working_memory(&mut convo).await;
            }
            convo.apply_prompt_append(settings.prompt_append.as_deref());

            // Render-time framing for the model-visible copy of the user's message. The raw text
            // is what was persisted, titled, dispatched, and stamped; the framing is ephemeral and
            // only reaches the model. See `turn` for the matching call and the same reasoning.
            let now = UtcStamp::now();
            let framed_user = self.frame_user_message(now, prev_user, user);

            if face_agent {
                // Streaming path (web-UI SSE): tokens are emitted live, so a post-turn deferral flag
                // can't retract an already-streamed reply — Gap 2 suppression is a buffered-`turn`
                // affordance (the Telegram surface). Pass a throwaway flag to satisfy the signature.
                let turn_deferral = Arc::new(AtomicBool::new(false));
                // `settings.capabilities`, not a second lookup: `TurnSettings` exists so a profile
                // switch cannot land between two reads of the same turn's authority, and this path was
                // quietly doing exactly that.
                let turn_runtime = self.build_face_runtime(
                    user,
                    session,
                    settings.capabilities.clone(),
                    turn_deferral,
                    &settings,
                );
                self.state_tool_surface(&mut convo, session, &settings, turn_runtime.as_ref());
                let ran = convo
                    .turn_stream(&executor, turn_runtime.as_ref(), &framed_user, events)
                    .await;
                turn_failure::keep_or_record(self, session, ran).await?;
            } else if self.surfacing_active() {
                let base_runtime = self.build_turn_runtime(
                    user,
                    session,
                    &[],
                    &settings.capabilities,
                    settings.profile.as_deref(),
                    settings.workspace,
                );
                let (turn_runtime, skills_block) =
                    self.surface_for_turn(user, &convo, base_runtime).await;
                convo.apply_skills_context(skills_block.as_deref());
                self.state_tool_surface(&mut convo, session, &settings, turn_runtime.as_ref());
                let ran = convo
                    .turn_stream(&executor, turn_runtime.as_ref(), &framed_user, events)
                    .await;
                turn_failure::keep_or_record(self, session, ran).await?
            } else {
                match self.dispatch_turn(user, &settings).await {
                    DispatchOutcome::Answered(reply) => {
                        convo.answer(user, &reply);
                        // Deliver the already-resolved reply as a single token so it renders through the
                        // existing SSE contract unchanged — no new event type needed.
                        let _ = events.send(AgentEvent::Token(reply)).await;
                    }
                    DispatchOutcome::Proceed(relevant_mcps) => {
                        let turn_runtime = self.build_turn_runtime(
                            user,
                            session,
                            &relevant_mcps,
                            &settings.capabilities,
                            settings.profile.as_deref(),
                            settings.workspace,
                        );
                        self.state_tool_surface(
                            &mut convo,
                            session,
                            &settings,
                            turn_runtime.as_ref(),
                        );
                        let ran = convo
                            .turn_stream(&executor, turn_runtime.as_ref(), &framed_user, events)
                            .await;
                        turn_failure::keep_or_record(self, session, ran).await?
                    }
                }
            }
            self.persist_tail(
                session,
                tail_after_user(convo.turn_tail(before)),
                parent_leaf,
                Some(turn_model),
                liberado_executor::take_turn_reasoning(&executor),
            )
            .await?;
            Ok(())
        })
        .await
    }

    /// The capability set a turn in `session` runs under.
    ///
    /// **A session with no profile gets the process-wide grant**, which is every conversation that
    /// existed before profiles and every one started without naming one. Falling back to the
    /// session's empty default instead would have silently stripped the tools from every existing
    /// chat the moment this shipped — a migration disguised as a feature.
    ///
    /// A *named* profile is authoritative even when its capability set is empty, so "this chat may
    /// call nothing" stays sayable and distinct from "nothing was chosen". The name is what carries
    /// the intent; an empty `capabilities` alone cannot.
    ///
    /// A session the store cannot produce a header for fails closed (no tools) — a lookup failure
    /// must not quietly become an authority change.
    /// Test-only since the streaming path stopped re-reading the grant it had already resolved:
    /// production reads authority exactly once per turn, through [`TurnSettings`]. Kept because four
    /// resolution tests assert on it directly, and they are the tests that pin "no profile means the
    /// process grant, an empty named profile means nothing".
    #[cfg(test)]
    async fn session_capabilities(&self, session: Ulid) -> CapabilitySet {
        self.turn_settings(session).await.capabilities
    }

    /// Everything a turn in `session` runs under, resolved once per turn.
    ///
    /// One lookup rather than three: capabilities, delegation and the prompt nudge all come from the
    /// same header read, and reading them separately would let a profile switch land *between* them —
    /// a turn running one profile's tools under another's delegation setting.
    ///
    /// A header read failure fails closed: an empty capability set, the turn still runs, the model
    /// just has no tools. That is distinct from "no profile" (process grant) and from a named
    /// profile that grants nothing.
    async fn turn_settings(&self, session: Ulid) -> TurnSettings {
        let header = match self.store.header(session).await {
            Ok(header) => header,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    session = %session,
                    "could not read session grant; failing closed (no tools this turn) so a \
                     store blip does not silently widen authority to the process-wide grant"
                );
                return TurnSettings {
                    capabilities: CapabilitySet::empty(),
                    delegation: self.delegation_mode,
                    prompt_append: None,
                    profile: None,
                    model: None,
                    automation_editor: false,
                    workspace: false,
                };
            }
        };
        // A *named* profile is authoritative; the absence of one means the daemon's defaults. See
        // `ConversationHeader::grant` for why the name, not an empty capability set, is the signal.
        let from_profile = Self::profile_model(&header);
        let workspace = self.workspace_for_grant(&header.grant);
        let mut settings = if header.grant.profile.is_none() {
            self.default_turn_settings()
        } else {
            TurnSettings {
                delegation: header
                    .grant
                    .capabilities
                    .delegation_allowed(header.grant.delegation, self.delegation_mode),
                capabilities: header.grant.capabilities,
                prompt_append: header.grant.prompt_append,
                profile: header.grant.profile,
                model: header.grant.model,
                automation_editor: false,
                workspace,
            }
        };
        settings.automation_editor = header.automation_editor;
        settings.model = self.resolve_turn_model(session, from_profile).await;
        settings
    }

    /// Which model this turn runs on, in precedence order.
    ///
    /// 1. **A pending pick** — a human chose a model for *this* conversation. The in-memory
    ///    pick (`POST /api/models/select` with a `conversation`, or `model` on the chat request)
    ///    wins over `pending_model` on the session header (`PATCH /api/conversations/{id}`).
    ///    The chosen string is used as-is. The turn stamps it on the user message and clears
    ///    the header field. It does not substitute another model.
    /// 2. **The profile's model**, when a session profile names one. Operator-declared.
    /// 3. **What this conversation last ran on**, read back off its own log. This is the sticky
    ///    behaviour: a conversation stays on the model that has been answering it, rather than
    ///    following the daemon-wide default when someone else changes it.
    /// 4. `None` — the provider's current model. New conversations, and every conversation that
    ///    predates this field.
    ///
    /// Note what (3) does to the process-wide picker: it no longer retunes conversations that
    /// already have history. That is the intended change — a global default is the right thing for
    /// a *new* chat and the wrong thing for one already in progress — but it is a change to what an
    /// existing control does, not only an addition.
    async fn resolve_turn_model(
        &self,
        session: Ulid,
        from_profile: Option<String>,
    ) -> Option<String> {
        self.model_precedence(session, from_profile, ConsumePending::Yes)
            .await
    }

    /// The precedence chain above, in one place.
    ///
    /// Taking the pending pick is the *only* thing that differs between a real turn and a query
    /// that reports which model a turn would use. Sharing the body is deliberate: this logic
    /// existed twice, and a compaction threshold asserted against a second copy of the rule would
    /// keep passing while the turn drifted away from it — §6 of `failure-modes.md`.
    async fn model_precedence(
        &self,
        session: Ulid,
        from_profile: Option<String>,
        consume: ConsumePending,
    ) -> Option<String> {
        let pending = self.pending_choice(session, consume).await;
        if let Some(pending) = pending {
            return Some(pending);
        }
        if from_profile.is_some() {
            return from_profile;
        }
        self.model_last_used(session).await
    }

    /// Which model this conversation's *next* turn would run on, without consuming the pending
    /// pick — so asking the question cannot steal the answer from the turn that follows.
    ///
    /// Same precedence as [`Self::turn_settings`], including on a header read failure: that path
    /// pins no profile model but must still honour a pending pick.
    async fn peek_turn_model(&self, session: Ulid) -> Option<String> {
        let from_profile = match self.store.header(session).await {
            Ok(header) => Self::profile_model(&header),
            Err(_) => None,
        };
        self.model_precedence(session, from_profile, ConsumePending::No)
            .await
    }

    /// The model a *named* session profile pins. No named profile means the daemon's defaults,
    /// which pin nothing — see [`Self::turn_settings`] for why the name is the signal rather than
    /// an empty capability set.
    fn profile_model(header: &ConversationHeader) -> Option<String> {
        if header.grant.profile.is_none() {
            None
        } else {
            header.grant.model.clone()
        }
    }

    /// The model that most recently ran in this conversation, from the log itself.
    ///
    /// Filters on [`Author`], never on `message.role`: subagent handoffs are authored
    /// `goal-session` and compaction writes `Named` nodes, all with assistant-role bodies. A
    /// role-based scan would silently move the conversation onto whichever model a delegation used.
    ///
    /// Returns `None` on a read failure rather than propagating: an unreadable log should fall back
    /// to the provider default, not fail the turn.
    async fn model_last_used(&self, session: Ulid) -> Option<String> {
        let nodes = self.store.leaf_path(session, None).await.ok()?;
        nodes
            .iter()
            .rev()
            .filter(|n| matches!(n.author, Author::User | Author::Assistant))
            .find_map(|n| n.model.clone())
    }
}

#[cfg(test)]
#[path = "sessions/tests.rs"]
mod tests;
