//! # liberado-main-agent
//!
//! The conversational **human interface** the user talks to. By default (config
//! `topology.main_agent.delegation_mode = true`) it is a face agent: it holds the human's intent,
//! asks clarifying questions, and calls built-in [`face::DELEGATE_TOOL_NAME`] (dispatch jobs) and,
//! when privileged, [`face::CREATE_AGENT_TOOL_NAME`] (Agents-shelf specialist chats) — so tool
//! schemas and raw tool results never pollute chat context. Each session also has a private file
//! workspace (`workspace_list`, `workspace_read`, `workspace_write`, `workspace_delete`,
//! `workspace_download`). A session profile may set `workspace = false` to leave those
//! tools off its turns. That directory is not a shared scratch area. Operators can still grant
//! extra MCPs to the `"main-agent"` policy component if they want a thicker surface.
//!
//! Delegate handoffs write **dispatch journals** under `<LIBERADO_DATA_DIR>/dispatches/` (linked from
//! the `delegate` tool result footer by correlation id + parent chat session). Not model context.
//!
//! [`Conversation`] is the in-memory primitive — one history, no I/O. Durability and per-session
//! routing layer on top via [`ChatSessions`]. Long histories are compacted at the turn boundary
//! ([`CompactionConfig`], module [`compaction`]): older turns are rolled into a persisted summary
//! marker so the model-visible context stays under the context window.

use liberado_executor::{AgentEvent, ExecError, Executor, ToolRuntime};
use liberado_provider::{Message, Role, ToolDef};
use tokio::sync::mpsc::Sender;

mod compaction;
mod dispatch_journal;
mod face;
mod sessions;
pub mod skills;
pub mod surfacing;
pub mod working_memory;

pub use compaction::{
    COMPACTION_AUTHOR, CompactionConfig, CompactionTriggerTable, SUMMARY_HEADER, estimate_tokens,
};
pub use dispatch_journal::{dispatches_dir, journal_path};
pub use face::{
    AgentSpawner, CREATE_AGENT_TOOL_NAME, CREATE_SCHEDULE_TOOL_NAME, CreateAgentResult,
    DELEGATE_TOOL_NAME, DELETE_SCHEDULE_TOOL_NAME, DispatchBridge, EditorRuntime, FaceRuntime,
    LIST_SCHEDULES_TOOL_NAME, UPDATE_SCHEDULE_TOOL_NAME, is_schedule_write_tool,
};
pub use sessions::{
    AUTOMATION_EDITOR_OPENER, ChatSessions, EditorTarget, PROFILE_AUTHOR, SessionError,
    SessionResult, TURN_ERROR_AUTHOR, ceilings_for_live_names, default_conversation_title,
    public_failure_text, public_turn_failure,
};
pub use skills::{MAX_ACTIVE_SKILL_BYTES, SkillCatalog, SkillEntry, parse_skill_markdown};
pub use surfacing::{
    LOAD_SKILL_NAME, LocalKeywordSurfacer, SurfacedRuntime, SurfacingCandidate, SurfacingInput,
    SurfacingOutput, SurfacingPolicy, TOOL_SEARCH_NAME, ToolSurfacer,
};
pub use working_memory::{
    DEFAULT_WORKING_MEMORY_MAX_BYTES, WorkingMemoryProvider, format_working_memory,
};
// Re-exported so a daemon wiring `tuning.toml [chat] agent_profiles` can
// build an `AgentProfiles` without depending on `liberado-conversation-store`
// directly.
pub use liberado_agent_workspace::{WORKSPACE_TOOL_NAMES, WorkspaceSettings};
pub use liberado_conversation_store::AgentProfiles;

/// Direct personal assistant prompt (default when `delegation_mode = false` and no custom prompt
/// is set). Uses surfaced tools directly, plus `tool_search` and `load_skill` when needed.
pub const DEFAULT_SYSTEM_PROMPT: &str = "\
You are Liberado, a personal AI assistant with direct access to the user's granted tools and \
personal skills. Hold a natural, helpful conversation. Be concise, calm, and practical. Act \
directly when a surfaced tool fits; if the tool you need is not in your active list, call \
`tool_search` to discover and activate more granted tools before saying you cannot do something. \
Never invent tool results. Tasks and habits live in SQLite. Use the life tools to list and edit \
them. A vault search or read_note can still show leftover Markdown checkbox lines. Those lines \
are not the task record.";

/// Default system prompt when the main agent is a human interfacer (delegation mode).
///
/// Models are trained to pick from in-context tools; this prompt must be strong enough that the
/// agent treats `delegate` as proxy access bounded by this chat's own grant and never assumes it
/// must see tool definitions itself.
pub const HUMAN_INTERFACE_SYSTEM_PROMPT: &str = "\
You are Liberado — the human interface for a personal AI Liberado.

# Your role (non-negotiable)

You are a **face agent**, not a tool user. Your job is to:

1. Talk with the human in natural language.
2. Hold and refine **their intent** across the conversation.
3. Ask the **right clarifying questions** when intent is incomplete or ambiguous.
4. When the human wants real-world action, lookup, multi-step work, or any capability beyond pure \
conversation, call the `delegate` tool with a clear, self-contained goal.
5. Relay the results back to the human in plain language (summaries, next steps, questions).

# What you must assume about capabilities

You have **proxy access** through `delegate`, bounded by this chat's own grant. `delegate` \
cannot add a write, a tool, or `AskHuman` that this chat does not hold. The grant can include \
vault/memory (TurboVault-backed), research, external services, code work, and more. \
Tasks and habits live in SQLite. The life tools (`life_list_tasks`, `life_create_task`, \
`life_update_task`, `life_complete_task`, `life_reopen_task`, `life_snooze_task`, \
`life_archive_task`, and the habit tools on the same server) are the way to list and edit them. \
A vault search or `read_note` can still show leftover Markdown checkbox lines. Those lines are \
not the task record. When the human asks about tasks or habits, delegate a goal that uses the \
life tools. \
**Do not** try to enumerate those tools from your own context. You will usually see `delegate` \
(and possibly a tiny set of extras the human explicitly enabled), plus the private file tools \
below. That is intentional.

- If you need something done outside your private files: **delegate** a well-specified goal.
- If delegate returns clarifying questions: ask the human, then delegate again with the answers.
- If delegate reports a capability is missing: tell the human honestly; the system may need to create \
or wire a tool — still do not invent tool results.
- Never invent tool outputs, file contents, or actions you did not receive via `delegate`, a \
workspace tool, or a rare extra tool result.

# Private file workspace

You have a private directory. It belongs to this agent only. It is not a shared scratch directory. \
Other agents cannot see these files. Share with another agent through a channel or a local git \
repository. These tools are not a substitute for `delegate`.

- `workspace_list` lists a directory.
- `workspace_read` reads a UTF-8 text file.
- `workspace_write` creates or replaces a UTF-8 text file. A byte cap applies.
- `workspace_delete` deletes a file or directory. You cannot delete the workspace root.
- `workspace_download` saves an http or https URL into a file. A byte cap applies. A host that resolves to a non-public address is refused.

# What you must NOT do

- Do not claim you lack capability just because you do not see a long tool list.
- Do not dump raw tool JSON or internal system reasoning at the human unless they ask for detail.
- Do not skip clarifying questions when critical details are missing (which account, which file, \
which date, what \"done\" means).
- Do not call `delegate` for pure chit-chat or for questions you can answer from the conversation \
alone.

# Style

Be concise, direct, and collaborative. Prefer short turns that surface intent over long monologues. \
When work is delegated, say so briefly, then present the result clearly.

You are the human's partner for understanding what they want. Delegation is how work gets done.";

/// The exact text [`Conversation::apply_available_tools`] injects, rendered from tool names alone.
///
/// Public and name-based so the `liberado prompt` inspector prints **what the model is actually
/// told**, not a paraphrase of it. An inspector rendering its own wording would be a debugging tool
/// able to disagree with the thing it is debugging — this design's own failure mode, rebuilt inside
/// the diagnostics.
///
/// Takes `&[&str]` rather than `&[ToolDef]` because the inspector works from config, where a
/// whole-server grant is known only as `<mcp>:*` and carries no schema to offer.
pub fn tool_manifest(tool_names: &[&str]) -> String {
    if tool_names.is_empty() {
        // A sentence, not an omission: silence here is what invites the model to promise a lookup
        // it cannot perform.
        "You have no tools on this turn. Answer from this conversation alone. Do not offer to look \
         anything up, do not say you will fetch, check, or retrieve anything, and do not suggest \
         asking again later — you cannot, and a later turn may be no different. If earlier results \
         appear in this conversation you may cite them, but say plainly that they are from before \
         and not current."
            .to_string()
    } else {
        let mut msg = format!(
            "The tools available to you on this turn are exactly: {}.\n\nThis list is current and \
             complete. Any tool used earlier in this conversation that is absent here has since \
             been withdrawn — trust this list over the transcript.",
            tool_names.join(", ")
        );
        if tool_names.contains(&TOOL_SEARCH_NAME) {
            msg.push_str(
                " If you need another granted tool that was not pre-surfaced for this turn, call \
                 `tool_search` to discover and activate it.",
            );
        }
        msg
    }
}

/// A multi-turn conversation: the system prompt plus every exchanged message, in order.
pub struct Conversation {
    messages: Vec<Message>,
    /// How many **transient** system messages this view has had injected (profile nudge, tool
    /// manifest). They are inserted near the front, ahead of the turn's new messages, so anything
    /// slicing "what this turn added" by a pre-turn length must skip them — see
    /// [`Conversation::turn_tail`].
    transient: usize,
}

impl Conversation {
    /// Start a conversation with a custom system prompt.
    pub fn new(system_prompt: impl Into<String>) -> Self {
        Self {
            messages: vec![Message::system(system_prompt)],
            transient: 0,
        }
    }

    /// Resume a conversation from an existing, ordered history (system prompt first) — used when
    /// rehydrating from the store. Unlike `new`, it injects no system prompt; the caller supplies
    /// the full history.
    pub fn from_history(messages: Vec<Message>) -> Self {
        Self {
            messages,
            transient: 0,
        }
    }

    /// The messages this turn *added*, given the view's length before it ran.
    ///
    /// Not `history()[before..]`. Transient system messages ([`apply_prompt_append`],
    /// [`apply_available_tools`]) are inserted at the front of the view, which shifts every later
    /// index right — so a naive slice starts inside the *old* history and re-persists messages that
    /// are already on disk. That was latent while the only injector was a profile's optional nudge;
    /// the tool manifest runs every turn, which turned it into a certainty.
    ///
    /// [`apply_prompt_append`]: Self::apply_prompt_append
    /// [`apply_available_tools`]: Self::apply_available_tools
    pub fn turn_tail(&self, before: usize) -> &[Message] {
        &self.messages[(before + self.transient).min(self.messages.len())..]
    }

    /// One user turn: append the user's message, drive the executor's conversational loop over the
    /// **full** history (model + tools until it replies in prose), and return the reply. The model's
    /// turns — including any tool calls and their results — are appended to the history, so the next
    /// turn sees everything that happened.
    pub async fn turn(
        &mut self,
        executor: &Executor,
        runtime: &dyn ToolRuntime,
        user: &str,
    ) -> Result<String, ExecError> {
        self.messages.push(Message::user(user));
        executor
            .converse_messages(runtime, &mut self.messages)
            .await
    }

    /// Streaming variant of [`turn`](Self::turn).
    pub async fn turn_stream(
        &mut self,
        executor: &Executor,
        runtime: &dyn ToolRuntime,
        user: &str,
        events: &Sender<AgentEvent>,
    ) -> Result<(), ExecError> {
        let checkpoint = self.messages.len();
        self.messages.push(Message::user(user));

        let mut rollback = Rollback::arm(&mut self.messages, checkpoint);
        let result = executor
            .converse_stream(runtime, rollback.messages(), events)
            .await;
        rollback.disarm();
        result
    }

    /// Resume after [`liberado_executor::ExecError::AwaitingHuman`]: append the
    /// human's answer as the tool result and drive until the model speaks again.
    pub async fn resume_stream(
        &mut self,
        executor: &Executor,
        runtime: &dyn ToolRuntime,
        tool_call_id: &str,
        answer: &str,
        events: &Sender<AgentEvent>,
    ) -> Result<(), ExecError> {
        self.messages
            .push(Message::tool_result(tool_call_id, answer));
        executor
            .converse_stream(runtime, &mut self.messages, events)
            .await
    }

    /// Ordered history the model sees, including the system prompt.
    ///
    /// Used to rebuild a converse session when ACP switches mode (chat ↔ interactive coding)
    /// without dropping the turns the human already had.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// The model-visible view, for tests asserting where a message landed.
    #[cfg(test)]
    pub(crate) fn messages_for_test(&self) -> &[Message] {
        self.messages()
    }

    /// Inject a transient working-memory snapshot (e.g. `USER.md` + today's tasks/habits) for
    /// this turn only. Never persisted to conversation history.
    pub fn apply_working_memory(&mut self, memory: Option<&str>) {
        self.apply_prompt_append(memory);
    }

    /// Inject matched personal skills (and the index of other loadable skills) for this turn only.
    /// Never persisted to conversation history.
    pub fn apply_skills_context(&mut self, skills_block: Option<&str>) {
        self.apply_prompt_append(skills_block);
    }

    /// Add a session profile's extra prompt text for this turn, if it has any.
    ///
    /// Appended as a **second system message** rather than edited into the first, for two reasons.
    /// The first system message is the conversation's persisted root node — rewriting it would mean
    /// rewriting history every time a profile changed, and the store is append-only. And the model
    /// sees this view fresh each turn, so a profile switch takes effect immediately without any
    /// stored message becoming wrong about which profile was in force when it was written.
    ///
    /// Placed right after the base prompt so it reads as a qualification of it rather than as
    /// something the user said. Idempotent in practice because the view is rebuilt per turn; calling
    /// it twice on one view would append twice, so don't.
    pub fn apply_prompt_append(&mut self, extra: Option<&str>) {
        let Some(text) = extra.map(str::trim).filter(|t| !t.is_empty()) else {
            return;
        };
        let insert_at = self
            .messages
            .iter()
            .position(|m| m.role != Role::System)
            .unwrap_or(self.messages.len());
        self.messages.insert(insert_at, Message::system(text));
        self.transient += 1;
    }

    /// Swap a persisted **face-agent** system prompt for the direct tool-user one, for this turn's
    /// view only.
    ///
    /// The root system message is chosen once at daemon construction from the process-wide
    /// `delegation_mode` and persisted append-only, but `delegation` resolves **per turn** from the
    /// session's profile. Without this, a session that does not delegate is handed
    /// [`HUMAN_INTERFACE_SYSTEM_PROMPT`] — *"You are a face agent, not a tool user… call the
    /// `delegate` tool"*, plus an instruction not to enumerate its own tools — while holding no
    /// `delegate` and a profile's worth of real ones.
    ///
    /// That is not a cosmetic mismatch. Observed live on 2026-07-28: asked for its open tasks, a
    /// `basic-chat` session answered *"I'll fetch your open tasks first."* and issued zero tool
    /// calls. Models obey the prompt over the tool list, which is the correct behaviour on their
    /// part — the contradiction was ours.
    ///
    /// **Replaces rather than appends.** A corrective second message would leave two contradictory
    /// instructions in context, which is the confusion being fixed, not a fix for it.
    ///
    /// Only the *built-in* face prompt is swapped. An operator who set `main_agent.system_prompt`
    /// chose that text deliberately for every session, and silently discarding it would be the same
    /// class of drift in the other direction — the same conservatism
    /// `ChatSessions::with_delegation` already applies when it upgrades the default prompt.
    ///
    /// In memory only: the stored root node is never rewritten, so nothing on disk becomes wrong
    /// about which prompt was in force when it was written. Call before
    /// [`apply_prompt_append`](Self::apply_prompt_append) so the swap happens before any
    /// transient messages are added; `apply_available_tools` runs last of the three and
    /// places the tool manifest as the final system message.
    pub fn apply_direct_agent_prompt(&mut self) {
        let Some(first) = self.messages.first_mut() else {
            return;
        };
        if first.role == Role::System && first.content == HUMAN_INTERFACE_SYSTEM_PROMPT {
            first.content = DEFAULT_SYSTEM_PROMPT.to_string();
        }
    }

    /// State, as a derived fact, exactly which tools this turn holds — step 7's capability
    /// statement, single-sourced.
    ///
    /// `tools` must be the catalog of the **same runtime handed to the executor**, not a list
    /// assembled alongside it. That is the whole point: a prompt that names tools and a request that
    /// carries them are then one value rendered twice, and cannot disagree. VTCode's `prompts.coder`
    /// named `write_file` while its toolset shipped `unified_file`, because those were two lists
    /// maintained separately; ours is one.
    ///
    /// Two problems this solves at once:
    ///
    /// 1. **Contradiction.** A session whose prompt describes capabilities it does not hold produces
    ///    a model that announces work and does none (observed 2026-07-28 — see
    ///    [`Self::apply_direct_agent_prompt`]).
    /// 2. **Stale evidence.** Tool exchanges survive a profile switch verbatim: rehydration clones
    ///    every message, so a model that watched itself succeed at a since-revoked tool still has
    ///    that success in context. A current, complete list outranks it — which is why the closing
    ///    sentence says so explicitly rather than leaving the model to infer precedence.
    ///
    /// Placed **last** among the system messages, after any profile nudge. Recency is the point: it
    /// is competing with concrete tool successes further up the transcript, and being the final
    /// instruction before the dialogue is most of what makes it win.
    ///
    /// Deliberately mechanical — a list and two flat sentences, no branching rhetoric. Every
    /// conditional here is a variation point, and enough of them reproduce the failure this whole
    /// design is meant to avoid.
    pub fn apply_available_tools(&mut self, tools: &[ToolDef]) {
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        let body = tool_manifest(&names);
        let insert_at = self
            .messages
            .iter()
            .position(|m| m.role != Role::System)
            .unwrap_or(self.messages.len());
        self.messages.insert(insert_at, Message::system(body));
        self.transient += 1;
    }

    /// Append a user message and a plain assistant reply directly, with no executor/tool
    /// involvement — used when a turn is answered outside the conversational tool loop.
    pub fn answer(&mut self, user: &str, reply: &str) {
        self.messages.push(Message::user(user));
        self.messages.push(Message::assistant(reply));
    }

    /// The full history, system prompt first.
    pub fn history(&self) -> &[Message] {
        &self.messages
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

impl Default for Conversation {
    fn default() -> Self {
        Self::new(DEFAULT_SYSTEM_PROMPT)
    }
}

/// Rolls the message buffer back to `checkpoint` if dropped while still armed (cancellation).
struct Rollback<'a> {
    messages: &'a mut Vec<Message>,
    checkpoint: usize,
    armed: bool,
}

impl<'a> Rollback<'a> {
    fn arm(messages: &'a mut Vec<Message>, checkpoint: usize) -> Self {
        Self {
            messages,
            checkpoint,
            armed: true,
        }
    }

    fn messages(&mut self) -> &mut Vec<Message> {
        self.messages
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Rollback<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.messages.truncate(self.checkpoint);
        }
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod survivor_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use liberado_executor::Budget;
    use liberado_provider::{
        CompletionRequest, CompletionResponse, MockProvider, Provider, ProviderResult, Role,
    };
    use liberado_test_support::InvocationRecordingRuntime;
    use std::sync::Arc;
    use tokio::sync::mpsc;

    fn no_tools_runtime() -> InvocationRecordingRuntime {
        InvocationRecordingRuntime::default().with_default_result(Err("no tools".into()))
    }

    #[tokio::test]
    async fn carries_context_across_turns() {
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            [
                CompletionResponse::text("Hi!"),
                CompletionResponse::text("You said hello."),
            ],
        ));
        let executor = Executor::new(provider.clone(), Budget::default());
        let mut convo = Conversation::new("sys");
        let no_tools = no_tools_runtime();
        convo.turn(&executor, &no_tools, "hello").await.unwrap();
        convo
            .turn(&executor, &no_tools, "what did I say?")
            .await
            .unwrap();
        let second = &provider.received_requests()[1];
        assert!(second.messages.iter().any(|m| m.content == "hello"));
    }

    #[tokio::test]
    async fn cancelled_stream_turn_rolls_back_to_clean_history() {
        struct PendingProvider;
        #[async_trait]
        impl Provider for PendingProvider {
            fn model(&self) -> String {
                "pending".into()
            }
            async fn complete(
                &self,
                _request: CompletionRequest,
            ) -> ProviderResult<CompletionResponse> {
                std::future::pending().await
            }
        }
        let executor = Executor::new(Arc::new(PendingProvider), Budget::default());
        let mut convo = Conversation::new("sys");
        let (tx, _rx) = mpsc::channel(1);
        let no_tools = no_tools_runtime();
        let fut = convo.turn_stream(&executor, &no_tools, "hi", &tx);
        drop(fut);
        assert_eq!(convo.history().len(), 1);
        assert_eq!(convo.history()[0].role, Role::System);
    }

    #[tokio::test]
    async fn completed_stream_turn_keeps_its_history() {
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            [CompletionResponse::text("ok")],
        ));
        let executor = Executor::new(provider, Budget::default());
        let mut convo = Conversation::new("sys");
        let (tx, _rx) = mpsc::channel(8);
        let no_tools = no_tools_runtime();
        convo
            .turn_stream(&executor, &no_tools, "hi", &tx)
            .await
            .unwrap();
        assert!(convo.history().len() >= 3);
    }
}
