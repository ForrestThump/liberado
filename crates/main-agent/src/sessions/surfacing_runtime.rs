//! Per-turn tool/skill surfacing, working memory injection, dispatch, and runtime assembly.

use super::*;

impl ChatSessions {
    /// Log the tool surface this turn actually holds, then state it to the model.
    ///
    /// Both from one `catalog()` call on the runtime being handed to the executor, so the operator's
    /// log line and the model's prompt can never describe different tool sets. Reading it twice
    /// would reintroduce, in the diagnostics, exactly the drift the manifest exists to remove.
    ///
    /// At INFO because this is the line whose absence cost three debugging rounds: `tool surface
    /// ready` fires once at boot with the daemon default, so nothing recorded what any individual
    /// session was offered, and every profile failure had to be diagnosed through the store and the
    /// source instead of the log.
    pub(super) fn state_tool_surface(
        &self,
        convo: &mut Conversation,
        session: Ulid,
        settings: &TurnSettings,
        runtime: &dyn ToolRuntime,
    ) {
        let catalog = runtime.catalog();
        let names: Vec<&str> = catalog.iter().map(|t| t.name.as_str()).collect();
        tracing::info!(
            session = %session,
            profile = settings.profile.as_deref().unwrap_or("(none)"),
            delegation = settings.delegation,
            workspace = settings.workspace,
            count = names.len(),
            tools = ?names,
            "chat turn: tool surface"
        );
        convo.apply_available_tools(&catalog);
    }

    /// The daemon-wide delegation default, for tests asserting the inherit path without hard-coding
    /// what that default happens to be.
    #[cfg(test)]
    pub(crate) fn delegation_mode_for_test(&self) -> bool {
        self.delegation_mode
    }

    pub(super) fn default_turn_settings(&self) -> TurnSettings {
        turn_settings::bare(self)
    }

    /// The MCP tools this **session** may call directly.
    ///
    /// `capabilities` is the session's own grant — its profile — not the process-wide
    /// `self.capabilities`. That is the whole of per-session tool scoping: the runtime was already
    /// rebuilt per turn and already handed the session id, so the only thing missing was asking the
    /// session what it is allowed to do.
    ///
    /// Built with `from_capabilities`, which enforces per **tool** and fails closed. The MCP-name
    /// constructor could not express a partial grant, and its empty-list-means-everything default
    /// would turn a restrictive profile into an unrestricted one.
    ///
    /// The risk gate uses this same set. Gating on the process grant would show a session-only
    /// tool and then refuse the call.
    pub(super) fn scoped_extras_runtime(
        &self,
        user: &str,
        session: Ulid,
        capabilities: CapabilitySet,
        profile: Option<&str>,
    ) -> Arc<dyn ToolRuntime> {
        if capabilities.granted_mcps().is_empty() && capabilities.granted_tools().is_empty() {
            return Arc::new(NoToolsRuntime);
        }
        let scoped: Arc<dyn ToolRuntime> = Arc::new(ScopedRuntime::from_capabilities(
            self.runtime.clone(),
            capabilities.clone(),
        ));
        // Never return raw scoped tools when a live catalog (or snapshot gate data) is configured:
        // empty boot-time `consequences` must not bypass Write(zone)/consequence after reload.
        if !self.risk_gate_enabled() {
            return scoped;
        }
        Arc::new(self.gate_with_session_grant(scoped, capabilities, user, session, profile))
    }

    pub(super) fn surfacing_active(&self) -> bool {
        self.surfacing_policy.enabled && self.tool_surfacer.is_some()
    }

    pub(super) async fn inject_working_memory(&self, convo: &mut Conversation) {
        let Some(provider) = self.working_memory.get() else {
            return;
        };
        if let Some(snapshot) = provider.snapshot(None).await {
            convo.apply_working_memory(Some(&snapshot));
        }
    }

    pub(super) fn load_skills(&self) -> Arc<crate::skills::SkillCatalog> {
        if let Some(catalog) = &self.skills_override {
            return Arc::clone(catalog);
        }
        if self.skill_dirs.is_empty() {
            return Arc::new(crate::skills::SkillCatalog::default());
        }
        Arc::new(crate::skills::SkillCatalog::load_from_dirs(
            &self.skill_dirs,
        ))
    }

    pub(super) async fn surface_for_turn(
        &self,
        user: &str,
        convo: &Conversation,
        base_runtime: Box<dyn ToolRuntime>,
    ) -> (Box<dyn ToolRuntime>, Option<String>) {
        let skills = self.load_skills();
        let granted = base_runtime.catalog();
        if granted.is_empty() && skills.is_empty() {
            return (base_runtime, None);
        }
        let Some(surfacer) = &self.tool_surfacer else {
            return (base_runtime, None);
        };
        let input = crate::surfacing::SurfacingInput {
            user_message: user.to_string(),
            recent_context: Self::recent_dialogue_snippets(convo, 4),
            tools: granted
                .iter()
                .map(|t| crate::surfacing::SurfacingCandidate {
                    id: t.name.clone(),
                    description: t.description.clone(),
                })
                .collect(),
            skills: skills
                .entries()
                .iter()
                .map(|s| crate::surfacing::SurfacingCandidate {
                    id: s.name.clone(),
                    description: s.description.clone(),
                })
                .collect(),
            threshold: self.surfacing_policy.threshold,
            max_tools: self.surfacing_policy.max_tools,
            max_skills: self.surfacing_policy.max_skills,
        };
        let selection = surfacer.surface(&input).await;
        let mut initial_tools = selection.tool_names;
        for skill_name in &selection.skill_names {
            if let Some(skill) = skills.find(skill_name) {
                initial_tools.extend(skill.recommended_tools.iter().cloned());
            }
        }
        for skill in skills.entries().iter().filter(|s| s.always) {
            initial_tools.extend(skill.recommended_tools.iter().cloned());
        }
        tracing::debug!(
            surfaced_tools = initial_tools.len(),
            total_granted = granted.len(),
            surfaced_skills = selection.skill_names.len(),
            fallback = selection.used_fallback,
            "chat: pre-turn tool/skill surfacing complete"
        );
        let skills_block = skills.render_turn_context(&selection.skill_names);
        let runtime = crate::surfacing::SurfacedRuntime::new(
            base_runtime,
            skills,
            initial_tools,
            &self.surfacing_policy.always_surface,
        );
        (Box::new(runtime), skills_block)
    }

    pub(super) fn recent_dialogue_snippets(convo: &Conversation, limit: usize) -> Vec<String> {
        convo
            .messages()
            .iter()
            .rev()
            .filter(|m| matches!(m.role, Role::User | Role::Assistant))
            .filter(|m| !m.content.trim().is_empty())
            .take(limit)
            .map(|m| {
                let role = if m.role == Role::User {
                    "user"
                } else {
                    "assistant"
                };
                let snippet: String = m.content.trim().chars().take(180).collect();
                format!("{role}: {snippet}")
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    /// Classify `user` via the dispatcher (when attached and this session still delegates).
    /// `delegation = false` returns [`DispatchOutcome::Proceed`] with no classifier call.
    pub(super) async fn dispatch_turn(
        &self,
        user: &str,
        settings: &TurnSettings,
    ) -> DispatchOutcome {
        let delegation = settings.delegation;
        let Some(dispatcher) = delegation.then_some(self.dispatcher.as_ref()).flatten() else {
            return DispatchOutcome::Proceed(Vec::new()); // no dispatcher, or a direct profile
        };

        let dispatch_caps = if self.dispatcher_capabilities.capabilities.is_empty() {
            self.capabilities.clone()
        } else {
            self.dispatcher_capabilities.clone()
        };
        let req = DispatchRequest {
            goal: user.to_string(),
            // M1b: routing excludes peers marked degraded after connect/transport failure.
            catalog: self.dispatch_catalog.routing_descriptors(),
            capabilities: dispatch_caps.clone(),
            reaction_depth: 0, // user-initiated, not a background reaction
            zone_write_classes: self.zone_write_classes.clone(),
            risk_waivers: self.risk_waivers.clone(),
            direct: false,
        };
        let decision = match dispatcher.dispatch(&req).await {
            Ok(decision) => decision,
            Err(e) => {
                tracing::warn!(error = %e, "chat dispatch failed — proceeding without routing");
                return DispatchOutcome::Proceed(Vec::new());
            }
        };
        if let DispatchAction::ExecuteDirect { relevant_mcps, .. } = &decision.action {
            return DispatchOutcome::Proceed(relevant_mcps.clone());
        }

        // Non-ExecuteDirect: hosted session on the hub (E4). No second engine.
        let Some(hub) = &self.goals else {
            return DispatchOutcome::Answered(
                "I classified this as work that needs the dispatcher pack, but no goal hub is \
                 attached — cannot run it."
                    .into(),
            );
        };
        let correlation_id = format!("chat-{}", Ulid::new());
        // Same bound as `delegate`: the caller ∩ the dispatcher ceiling, then no AskHuman.
        let grant_caps =
            crate::face::delegated_capabilities(&settings.capabilities, &dispatch_caps);
        let goal = GoalSpec {
            id: None,
            description: user.to_string(),
            success_criteria: Vec::new(),
            domain: DomainHint::from("dispatch"),
            max_turns: 0,
            max_idle_secs: None,
            origin: Some(SessionOrigin::from_correlation(&correlation_id)),
            profile: None,
            direct: false,
            payload: serde_json::json!({ "source": "chat-preturn" }),
        };
        let session_id = match hub
            .start_background(
                goal,
                SessionGrant {
                    capabilities: grant_caps,
                    profile: None,
                    overrides: serde_json::Value::Null,
                    ..Default::default()
                },
            )
            .await
        {
            Ok(id) => id,
            Err(e) => {
                return DispatchOutcome::Answered(format!(
                    "I ran into a problem starting that work: {e}"
                ));
            }
        };
        match hub.await_terminal(&session_id).await {
            Ok(snap) => {
                let summary = snap
                    .session
                    .result
                    .as_ref()
                    .map(|r| r.summary.clone())
                    .unwrap_or_else(|| "finished with no summary".into());
                DispatchOutcome::Answered(summary)
            }
            Err(e) => DispatchOutcome::Answered(format!("I ran into a problem handling that: {e}")),
        }
    }

    /// Build a per-turn [`ToolRuntime`] that scopes the visible tool surface to the granted
    /// capabilities (further narrowed by `relevant_mcps` when the dispatcher supplied one — see
    /// [`dispatch_turn`](Self::dispatch_turn) and `DispatchTuning::narrow_direct_tools`) and wraps
    /// the result in [`RiskGatedToolRuntime`] for capability / consequence / magnitude guards.
    ///
    /// When no guard configuration is attached (and no live catalog), returns the raw
    /// `self.runtime` unchanged. If a live catalog is wired, never pass through unscoped tools —
    /// empty grants mean no tools (not every peer on the live registry).
    pub(super) fn build_turn_runtime(
        &self,
        user: &str,
        session: Ulid,
        relevant_mcps: &[String],
        capabilities: &CapabilitySet,
        profile: Option<&str>,
        workspace: bool,
    ) -> Box<dyn ToolRuntime> {
        // Deliberately still `self.capabilities`: this asks "is this daemon guarded at all", which is
        // a property of the *process*, not of one session. Reading the session's set here would let a
        // profile that legitimately grants nothing ("this chat may call nothing") fall into the
        // unguarded fixture branch and be handed every tool — a fail-open in the one case that most
        // needs to fail closed.
        if self.capabilities.capabilities.is_empty()
            && self.consequences.is_empty()
            && self.live_catalog.is_none()
        {
            // Truly unguarded test fixtures — raw runtime only when no live catalog is attached.
            return search_scope::wrap(
                session,
                self.attach_workspace(
                    session,
                    Box::new(DecoratingRuntime::passthrough(self.runtime.clone())),
                    workspace,
                ),
            );
        }

        // Capability scoping: surface only what *this session* is granted, every turn, regardless of
        // how the message is phrased. The model sees the full granted tool set (robust — no missed
        // requests).
        //
        // Scoped by **capability, not by MCP name**. `granted_mcps()` reports only `ExecuteMcp`, so
        // an `ExecuteTool("turbovault:tasks_list")` grant contributed nothing to an MCP-level
        // allow-list and a per-tool profile surfaced no tools at all. `from_capabilities` is the
        // constructor step 1 added for exactly this — "the only one that can express a partial grant
        // over a single MCP" — and this path had never adopted it.
        //
        // And the session's set, not the process's. The face path has always passed the session
        // grant explicitly; this one read `self.capabilities`, so a profile resolved into the
        // header, showed up over the API, and then surfaced as nothing — on precisely the path its
        // own `delegation = false` selects. An unprofiled session resolves to the process grant, so
        // this is unchanged for every chat that names no profile.
        //
        // Dispatcher narrowing (the token-efficiency piece — see module docs) is applied *within*
        // the grant and can only shrink it: a capability survives only if the goal's relevant MCPs
        // mention its server. Non-execute capabilities pass through untouched — they say nothing
        // about which tools to surface, and dropping them here would quietly narrow the risk gate.
        let scope: CapabilitySet = if relevant_mcps.is_empty() {
            capabilities.clone()
        } else {
            CapabilitySet::from_iter(
                capabilities
                    .capabilities
                    .iter()
                    .filter(|c| match c {
                        Capability::ExecuteMcp(name) => relevant_mcps.iter().any(|r| r == name),
                        Capability::ExecuteTool(qualified) => {
                            relevant_mcps.iter().any(|r| r == mcp_of(qualified))
                        }
                        _ => true,
                    })
                    .cloned(),
            )
        };
        tracing::debug!(tools = ?scope.granted_tools(), "chat turn tool scope");
        // Fails closed on an empty set by construction, so no no-tools special case is needed:
        // `ScopedRuntime::new`'s empty allow-list means pass-through, which is the wrong sense for a
        // grant and was previously guarded by hand.
        let inner: Arc<dyn ToolRuntime> = Arc::new(ScopedRuntime::from_capabilities(
            self.runtime.clone(),
            scope,
        ));

        // Gate on the session grant, not the narrowed `scope` and not the process grant.
        // Narrowing only hides tools. Dropping Write and the other non-execute capabilities
        // here would shrink the gate. See the filter above.
        search_scope::wrap(
            session,
            self.attach_workspace(
                session,
                Box::new(self.gate_with_session_grant(
                    inner,
                    capabilities.clone(),
                    user,
                    session,
                    profile,
                )),
                workspace,
            ),
        )
    }
}

/// What [`ChatSessions::dispatch_turn`] resolved to.
pub(super) enum DispatchOutcome {
    /// No dispatch routing to do (no dispatcher attached, dispatch failed, or the decision was
    /// `ExecuteDirect`) — the caller runs the normal streaming execution path, scoped to these
    /// MCPs when non-empty (the dispatcher's narrowing hint — see `DispatchTuning::narrow_direct_tools`
    /// and `ChatSessions::build_turn_runtime`); empty means no narrowing, use the full grant.
    Proceed(Vec<String>),
    /// The turn is already answered (a clarifying question, a proposal confirmation, or a
    /// subagent's report) — this text is the final reply, no execution needed.
    Answered(String),
}

/// A runtime that exposes no tools — used when the chat agent holds no MCP grants, so the model is
/// shown an empty catalog (capability scoping, not `ScopedRuntime`'s empty-means-all default).
pub(super) struct NoToolsRuntime;

#[async_trait::async_trait]
impl ToolRuntime for NoToolsRuntime {
    fn catalog(&self) -> Vec<liberado_provider::ToolDef> {
        Vec::new()
    }

    async fn invoke(&self, _call: &liberado_provider::ToolInvocation) -> Result<String, String> {
        Err("no tools are granted to this chat agent".into())
    }
}
