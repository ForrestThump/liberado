//! Pre-turn tool and skill surfacing plus on-demand `tool_search` and `load_skill`.
//!
//! Replaces the 3-hop `Face -> delegate -> Dispatcher -> Orchestrator` path for normal personal
//! chat turns. Before a turn runs, a [`ToolSurfacer`] (Gemini Decision 2 in production, or
//! [`LocalKeywordSurfacer`] offline) scores the session's granted tools and personal skills
//! against the user message.
//!
//! # Authority invariant
//!
//! The surfacer is an **advisor**, never a grantor. [`SurfacedRuntime`] wraps an already
//! capability-scoped and risk-gated `ToolRuntime`. Every surfaced tool, skill-recommended tool,
//! and `tool_search` hit is filtered strictly through `inner.catalog()`. Authority can never widen.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use liberado_executor::ToolRuntime;
use liberado_provider::{ToolDef, ToolInvocation};
use serde_json::json;

use crate::skills::SkillCatalog;

/// Built-in read-only metadata tool to search and activate remaining granted tools on demand.
pub const TOOL_SEARCH_NAME: &str = "tool_search";

/// Built-in read-only metadata tool to load a personal skill's full instructions on demand.
pub const LOAD_SKILL_NAME: &str = "load_skill";

/// One candidate tool or skill passed to a [`ToolSurfacer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfacingCandidate {
    pub id: String,
    pub description: String,
}

/// Request sent to a [`ToolSurfacer`] before each direct chat turn.
#[derive(Debug, Clone)]
pub struct SurfacingInput {
    pub user_message: String,
    pub recent_context: Vec<String>,
    pub tools: Vec<SurfacingCandidate>,
    pub skills: Vec<SurfacingCandidate>,
    pub threshold: f64,
    pub max_tools: usize,
    pub max_skills: usize,
}

/// Selected tool and skill IDs returned by a [`ToolSurfacer`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurfacingOutput {
    pub tool_names: Vec<String>,
    pub skill_names: Vec<String>,
    pub used_fallback: bool,
}

/// Runtime settings controlling pre-turn surfacing inside [`crate::ChatSessions`].
#[derive(Debug, Clone)]
pub struct SurfacingPolicy {
    pub enabled: bool,
    pub threshold: f64,
    pub max_tools: usize,
    pub max_skills: usize,
    pub always_surface: Vec<String>,
}

impl Default for SurfacingPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold: 0.45,
            max_tools: 12,
            max_skills: 3,
            always_surface: Vec::new(),
        }
    }
}

/// Narrow-waist contract for pre-turn tool and skill relevance scoring.
///
/// Production wires `GeminiDecisionSurfacer` (calling `gemini-decision-2` via the Gemini
/// Decisions API); offline runs and unit tests use [`LocalKeywordSurfacer`].
#[async_trait]
pub trait ToolSurfacer: Send + Sync {
    async fn surface(&self, input: &SurfacingInput) -> SurfacingOutput;
}

/// Fast, deterministic, zero-network keyword overlap scorer.
///
/// Used both as the offline fallback when Gemini Decisions API is unconfigured or errors,
/// and as the test default.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalKeywordSurfacer;

#[async_trait]
impl ToolSurfacer for LocalKeywordSurfacer {
    async fn surface(&self, input: &SurfacingInput) -> SurfacingOutput {
        let query_tokens = tokenize(&combined_query(input));
        let tool_names = rank_candidates(&input.tools, &query_tokens, input.max_tools);
        let skill_names = rank_candidates(&input.skills, &query_tokens, input.max_skills);
        SurfacingOutput {
            tool_names,
            skill_names,
            used_fallback: true,
        }
    }
}

fn combined_query(input: &SurfacingInput) -> String {
    if input.recent_context.is_empty() {
        return input.user_message.clone();
    }
    let mut parts = input.recent_context.clone();
    parts.push(input.user_message.clone());
    parts.join(" ")
}

fn rank_candidates(
    candidates: &[SurfacingCandidate],
    query_tokens: &HashSet<String>,
    limit: usize,
) -> Vec<String> {
    if query_tokens.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(usize, &str)> = candidates
        .iter()
        .filter_map(|cand| {
            let score = candidate_score(cand, query_tokens);
            (score > 0).then_some((score, cand.id.as_str()))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, id)| id.to_string())
        .collect()
}

fn candidate_score(cand: &SurfacingCandidate, query_tokens: &HashSet<String>) -> usize {
    let id_tokens = tokenize(&cand.id);
    let desc_tokens = tokenize(&cand.description);
    let id_hits = id_tokens
        .iter()
        .filter(|tok| token_matches(tok, query_tokens))
        .count();
    let desc_hits = desc_tokens
        .iter()
        .filter(|tok| token_matches(tok, query_tokens))
        .count();
    id_hits * 3 + desc_hits
}

fn token_matches(cand_tok: &str, query_tokens: &HashSet<String>) -> bool {
    if query_tokens.contains(cand_tok) {
        return true;
    }
    cand_tok.len() >= 4
        && query_tokens
            .iter()
            .any(|q| q.len() >= 4 && (q.starts_with(cand_tok) || cand_tok.starts_with(q)))
}

fn tokenize(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.to_ascii_lowercase())
        .filter(|w| w.len() >= 2 && !is_stopword(w))
        .collect()
}

fn is_stopword(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "with"
            | "that"
            | "this"
            | "from"
            | "your"
            | "have"
            | "what"
            | "can"
            | "you"
            | "please"
            | "about"
            | "into"
            | "some"
            | "are"
            | "was"
            | "not"
    )
}

/// Dynamic per-turn `ToolRuntime` that starts with surfaced tools + `tool_search` (and
/// `load_skill` when skills exist), and activates additional granted tools when searched.
pub struct SurfacedRuntime {
    inner: Box<dyn ToolRuntime>,
    skills: Arc<SkillCatalog>,
    /// Active tool names currently offered in `catalog()`. Always a subset of `inner.catalog()`.
    active: Mutex<HashSet<String>>,
    /// Whether `inner` has at least one tool that can be searched.
    offer_search: bool,
}

impl SurfacedRuntime {
    /// Construct a surfaced runtime over an already-scoped, risk-gated inner runtime.
    pub fn new(
        inner: Box<dyn ToolRuntime>,
        skills: Arc<SkillCatalog>,
        initial_tools: impl IntoIterator<Item = String>,
        always_surface: &[String],
    ) -> Self {
        let granted = inner.catalog();
        let granted_names: HashSet<String> = granted.iter().map(|t| t.name.clone()).collect();
        let mut active = HashSet::new();

        for name in initial_tools {
            if granted_names.contains(&name) {
                active.insert(name);
            }
        }
        for tool in &granted {
            if is_pinned_tool(&tool.name, always_surface) {
                active.insert(tool.name.clone());
            }
        }
        let offer_search = !granted.is_empty();
        Self {
            inner,
            skills,
            active: Mutex::new(active),
            offer_search,
        }
    }

    pub fn tool_search_def() -> ToolDef {
        ToolDef::new(
            TOOL_SEARCH_NAME,
            "Search your granted tools by keyword or MCP name when a needed tool is not yet in \
             your active list. Matching tools are immediately activated so you can call them on \
             the next step.",
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keywords describing the action or domain (e.g. 'task', 'habit', 'calendar', 'weather', 'budget', 'search')."
                    },
                    "mcp": {
                        "type": "string",
                        "description": "Optional MCP server name filter (e.g. 'liberado-life')."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum tools to return and activate (default 8, max 20)."
                    }
                },
                "required": ["query"]
            }),
        )
    }

    pub fn load_skill_def() -> ToolDef {
        ToolDef::new(
            LOAD_SKILL_NAME,
            "Load the full instructions for an available personal skill by name, and activate \
             any granted tools that skill recommends.",
            json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Exact skill name from the available skills list."
                    }
                },
                "required": ["name"]
            }),
        )
    }

    fn handle_tool_search(&self, args: &serde_json::Value) -> Result<String, String> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let mcp_filter = args
            .get("mcp")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 20))
            .unwrap_or(8);

        let all_granted = self.inner.catalog();
        let matches = search_granted_tools(&all_granted, query, mcp_filter, limit);
        let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let mut activated = Vec::new();
        for tool in &matches {
            if active.insert(tool.name.clone()) {
                activated.push(tool.name.clone());
            }
        }
        let rows: Vec<serde_json::Value> = matches
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                })
            })
            .collect();
        Ok(json!({
            "matches": rows,
            "newly_activated": activated,
            "total_granted": all_granted.len(),
            "hint": "Matched tools are now active and can be called directly."
        })
        .to_string())
    }

    fn handle_load_skill(&self, args: &serde_json::Value) -> Result<String, String> {
        let Some(name) = args
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Err("load_skill requires a non-empty `name`".into());
        };
        let Some(skill) = self.skills.find(name) else {
            let names: Vec<&str> = self
                .skills
                .entries()
                .iter()
                .map(|e| e.name.as_str())
                .collect();
            return Err(format!(
                "unknown skill '{name}'. Available skills: {}",
                names.join(", ")
            ));
        };
        let granted_names: HashSet<String> =
            self.inner.catalog().into_iter().map(|t| t.name).collect();
        let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let mut activated = Vec::new();
        for tool in &skill.recommended_tools {
            if granted_names.contains(tool) && active.insert(tool.clone()) {
                activated.push(tool.clone());
            }
        }
        Ok(json!({
            "name": skill.name,
            "description": skill.description,
            "instructions": skill.body,
            "activated_tools": activated,
        })
        .to_string())
    }
}

fn is_pinned_tool(name: &str, always_surface: &[String]) -> bool {
    if name.starts_with("workspace_") || name == crate::CREATE_AGENT_TOOL_NAME {
        return true;
    }
    always_surface.iter().any(|rule| {
        let rule = rule.trim();
        !rule.is_empty() && (name == rule || (rule.ends_with(':') && name.starts_with(rule)))
    })
}

fn search_granted_tools(
    granted: &[ToolDef],
    query: &str,
    mcp_filter: Option<&str>,
    limit: usize,
) -> Vec<ToolDef> {
    let tokens = tokenize(query);
    let filtered: Vec<&ToolDef> = granted
        .iter()
        .filter(|t| match mcp_filter {
            Some(mcp) => {
                let prefix = t.name.split_once(':').map(|(m, _)| m).unwrap_or("");
                prefix.eq_ignore_ascii_case(mcp)
                    || t.name
                        .to_ascii_lowercase()
                        .contains(&mcp.to_ascii_lowercase())
            }
            None => true,
        })
        .collect();

    if tokens.is_empty() {
        return filtered.into_iter().take(limit).cloned().collect();
    }

    let mut scored: Vec<(usize, &ToolDef)> = filtered
        .into_iter()
        .filter_map(|tool| {
            let cand = SurfacingCandidate {
                id: tool.name.clone(),
                description: format!("{} {}", tool.description, tool.parameters),
            };
            let score = candidate_score(&cand, &tokens);
            (score > 0).then_some((score, tool))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, tool)| tool.clone())
        .collect()
}

#[async_trait]
impl ToolRuntime for SurfacedRuntime {
    fn catalog(&self) -> Vec<ToolDef> {
        let active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let mut by_name: HashMap<String, ToolDef> = HashMap::new();
        let mut out = Vec::new();
        for tool in self.inner.catalog() {
            if active.contains(&tool.name) {
                by_name.insert(tool.name.clone(), tool);
            }
        }
        let mut names: Vec<String> = by_name.keys().cloned().collect();
        names.sort();
        for name in names {
            if let Some(tool) = by_name.remove(&name) {
                out.push(tool);
            }
        }
        if self.offer_search {
            out.push(Self::tool_search_def());
        }
        if !self.skills.is_empty() {
            out.push(Self::load_skill_def());
        }
        out
    }

    async fn invoke(&self, call: &ToolInvocation) -> Result<String, String> {
        if call.name == TOOL_SEARCH_NAME {
            return self.handle_tool_search(&call.arguments);
        }
        if call.name == LOAD_SKILL_NAME {
            return self.handle_load_skill(&call.arguments);
        }
        self.inner.invoke(call).await
    }

    fn is_read_only(&self, name: &str) -> bool {
        if name == TOOL_SEARCH_NAME || name == LOAD_SKILL_NAME {
            return true;
        }
        self.inner.is_read_only(name)
    }

    fn parks_for_human(&self, name: &str) -> bool {
        if name == TOOL_SEARCH_NAME || name == LOAD_SKILL_NAME {
            return false;
        }
        self.inner.parks_for_human(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::SkillEntry;

    struct FakeCatalogRuntime(Vec<ToolDef>);

    #[async_trait]
    impl ToolRuntime for FakeCatalogRuntime {
        fn catalog(&self) -> Vec<ToolDef> {
            self.0.clone()
        }
        async fn invoke(&self, call: &ToolInvocation) -> Result<String, String> {
            Ok(format!("ran {}", call.name))
        }
    }

    fn sample_inner() -> Box<dyn ToolRuntime> {
        let tools = vec![
            ToolDef::new(
                "liberado-life:life_create_task",
                "Create a task in Liberado SQLite",
                json!({"type": "object"}),
            ),
            ToolDef::new(
                "liberado-life:life_checkin_habit",
                "Record a habit check-in and streak",
                json!({"type": "object"}),
            ),
            ToolDef::new(
                "weather:get_forecast",
                "Fetch current weather and 7-day forecast",
                json!({"type": "object"}),
            ),
            ToolDef::new(
                "workspace_read",
                "Read a private workspace file",
                json!({"type": "object"}),
            ),
        ];
        Box::new(FakeCatalogRuntime(tools))
    }

    #[tokio::test]
    async fn local_keyword_surfacer_ranks_relevant_tools_and_skills() {
        let surfacer = LocalKeywordSurfacer;
        let out = surfacer
            .surface(&SurfacingInput {
                user_message: "Add a task to buy groceries tomorrow".into(),
                recent_context: vec![],
                tools: vec![
                    SurfacingCandidate {
                        id: "liberado-life:life_create_task".into(),
                        description: "Create a task in Liberado".into(),
                    },
                    SurfacingCandidate {
                        id: "weather:get_forecast".into(),
                        description: "Get weather forecast".into(),
                    },
                ],
                skills: vec![SurfacingCandidate {
                    id: "brain-dump".into(),
                    description: "Capture messy thoughts into tasks and reminders".into(),
                }],
                threshold: 0.45,
                max_tools: 5,
                max_skills: 2,
            })
            .await;

        assert_eq!(out.tool_names, vec!["liberado-life:life_create_task"]);
        assert_eq!(out.skill_names, vec!["brain-dump"]);
        assert!(out.used_fallback);
    }

    #[tokio::test]
    async fn surfaced_runtime_starts_narrow_and_activates_via_tool_search() {
        let rt = SurfacedRuntime::new(
            sample_inner(),
            Arc::new(SkillCatalog::default()),
            vec![
                "liberado-life:life_create_task".into(),
                "ungranted:secret_tool".into(),
            ],
            &[],
        );

        let initial: Vec<String> = rt.catalog().into_iter().map(|t| t.name).collect();
        assert!(initial.contains(&"liberado-life:life_create_task".to_string()));
        assert!(initial.contains(&"workspace_read".to_string()));
        assert!(initial.contains(&TOOL_SEARCH_NAME.to_string()));
        assert!(!initial.contains(&"weather:get_forecast".to_string()));
        assert!(
            !initial.contains(&"ungranted:secret_tool".to_string()),
            "surfacer must never widen authority beyond inner catalog"
        );

        let result = rt
            .invoke(&ToolInvocation {
                id: "c1".into(),
                name: TOOL_SEARCH_NAME.into(),
                arguments: json!({"query": "weather forecast"}),
            })
            .await
            .expect("tool_search succeeds");
        assert!(result.contains("weather:get_forecast"));

        let after: Vec<String> = rt.catalog().into_iter().map(|t| t.name).collect();
        assert!(after.contains(&"weather:get_forecast".to_string()));
    }

    #[tokio::test]
    async fn load_skill_returns_body_and_activates_only_granted_tools() {
        let skills = Arc::new(SkillCatalog::from_entries(vec![SkillEntry {
            name: "habit-coach".into(),
            description: "Check in habits".into(),
            recommended_tools: vec![
                "liberado-life:life_checkin_habit".into(),
                "forbidden:admin_delete".into(),
            ],
            always: false,
            body: "Encourage small wins.".into(),
            source_path: None,
        }]));
        let rt = SurfacedRuntime::new(sample_inner(), skills, Vec::<String>::new(), &[]);
        assert!(rt.catalog().iter().any(|t| t.name == LOAD_SKILL_NAME));

        let body = rt
            .invoke(&ToolInvocation {
                id: "s1".into(),
                name: LOAD_SKILL_NAME.into(),
                arguments: json!({"name": "habit-coach"}),
            })
            .await
            .expect("load_skill succeeds");
        assert!(body.contains("Encourage small wins."));

        let after: Vec<String> = rt.catalog().into_iter().map(|t| t.name).collect();
        assert!(after.contains(&"liberado-life:life_checkin_habit".to_string()));
        assert!(!after.contains(&"forbidden:admin_delete".to_string()));
    }

    #[tokio::test]
    async fn chat_sessions_direct_surfaced_turn_uses_tool_search_skills_and_working_memory() {
        use crate::{ChatSessions, WorkingMemoryProvider};
        use liberado_executor::{Budget, Executor};
        use liberado_provider::{CompletionResponse, MockProvider, ToolInvocation as Inv};
        use liberado_session_store::SessionStore;

        struct StaticMemory;
        #[async_trait]
        impl WorkingMemoryProvider for StaticMemory {
            async fn snapshot(&self, _person: Option<&str>) -> Option<String> {
                Some("# Working Memory\n- Top task: Pay rent".into())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(SessionStore::open(dir.path()).await);
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            [
                // Turn 1: model does not see weather:get_forecast yet, calls tool_search
                CompletionResponse::tool_calls(vec![Inv {
                    id: "call_1".into(),
                    name: TOOL_SEARCH_NAME.into(),
                    arguments: json!({"query": "weather forecast"}),
                }]),
                // Turn 2: weather:get_forecast is now active; model invokes it directly
                CompletionResponse::tool_calls(vec![Inv {
                    id: "call_2".into(),
                    name: "weather:get_forecast".into(),
                    arguments: json!({}),
                }]),
                // Turn 3: final prose reply
                CompletionResponse::text("Sunny today, and remember to pay rent."),
            ],
        ));
        let skills = Arc::new(SkillCatalog::from_entries(vec![SkillEntry {
            name: "brain-dump".into(),
            description: "Capture messy thoughts".into(),
            recommended_tools: vec!["liberado-life:life_create_task".into()],
            always: false,
            body: "Capture fast and stay calm.".into(),
            source_path: None,
        }]));
        let base_rt: Arc<dyn ToolRuntime> = Arc::from(sample_inner());
        let sessions = ChatSessions::new(
            store,
            Executor::new(provider.clone(), Budget::default()),
            base_rt,
        )
        .with_tool_surfacer(Arc::new(LocalKeywordSurfacer), SurfacingPolicy::default())
        .with_skills(skills);
        sessions.set_working_memory(Arc::new(StaticMemory));

        let sid = sessions.create(None).await.unwrap();
        let reply = sessions
            .turn(sid, "Check the outside temperature")
            .await
            .unwrap();
        assert_eq!(reply, "Sunny today, and remember to pay rent.");

        let reqs = provider.received_requests();
        assert_eq!(reqs.len(), 3);
        // Working memory was injected transiently on request 1
        assert!(
            reqs[0]
                .messages
                .iter()
                .any(|m| m.content.contains("Top task: Pay rent")),
            "working memory must reach the model"
        );
        // Request 1 offered tool_search and NOT weather:get_forecast
        assert!(reqs[0].tools.iter().any(|t| t.name == TOOL_SEARCH_NAME));
        assert!(
            !reqs[0]
                .tools
                .iter()
                .any(|t| t.name == "weather:get_forecast")
        );
        // Request 2 dynamically gained weather:get_forecast right after tool_search!
        assert!(
            reqs[1]
                .tools
                .iter()
                .any(|t| t.name == "weather:get_forecast"),
            "executor must surface newly activated tools on the next step"
        );
        // Working memory is transient and never persisted to stored transcript
        let saved = sessions.history(sid).await.unwrap();
        assert!(
            !saved
                .iter()
                .any(|m| m.content.contains("Top task: Pay rent")),
            "working memory must stay transient and not pollute persisted history"
        );
    }
}
