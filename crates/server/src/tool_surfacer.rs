//! Gemini Decision 2 pre-turn tool and skill surfacer.
//!
//! Calls the Google AI Decisions API (`POST /v1beta/decisions`, model `gemini-decision-2`)
//! with one batched `noul` (yes/no calibrated probability) question per candidate tool and
//! personal skill. Evaluates the full catalog in a single ~150-250ms forward pass with zero
//! output tokens, then selects candidates above `threshold`.
//!
//! If the API key is absent, the request times out, or the endpoint errors, this falls back
//! transparently to [`LocalKeywordSurfacer`] so chat never stalls or breaks offline.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use liberado_config::ToolSurfacingConfig;
use liberado_main_agent::{
    LocalKeywordSurfacer, SurfacingCandidate, SurfacingInput, SurfacingOutput, ToolSurfacer,
};
use liberado_provider::SpendGuard;
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// HTTP client implementing [`ToolSurfacer`] over the Gemini Decisions API.
pub struct GeminiDecisionSurfacer {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    api_key: Option<String>,
    use_remote: bool,
    spend_guard: Option<Arc<SpendGuard>>,
}

impl GeminiDecisionSurfacer {
    /// Build from `[main_agent.tool_surfacing]` config, resolving `api_key_env` from the environment.
    pub fn from_config(cfg: &ToolSurfacingConfig) -> Self {
        let api_key = std::env::var(&cfg.api_key_env)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let use_remote = cfg.provider.eq_ignore_ascii_case("gemini_decisions") && api_key.is_some();
        let timeout = Duration::from_millis(cfg.timeout_ms.clamp(250, 15_000));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            endpoint: cfg.endpoint.clone(),
            model: cfg.model.clone(),
            api_key,
            use_remote,
            spend_guard: None,
        }
    }

    /// Attach the shared [`SpendGuard`] so Gemini Decisions calls count against the `"gemini"`
    /// monthly budget and fall back locally once the cap is hit.
    pub fn with_spend_guard(mut self, guard: Arc<SpendGuard>) -> Self {
        self.spend_guard = Some(guard);
        self
    }

    /// Construct explicitly for unit and integration tests (pointing at a mock HTTP server).
    #[cfg(test)]
    pub fn with_endpoint(endpoint: String, model: String, api_key: Option<String>) -> Self {
        let use_remote = api_key.is_some();
        Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .build()
                .expect("test http client"),
            endpoint,
            model,
            api_key,
            use_remote,
            spend_guard: None,
        }
    }

    async fn call_remote(&self, input: &SurfacingInput) -> Result<SurfacingOutput, String> {
        let Some(api_key) = self.api_key.as_deref() else {
            return Err("missing Gemini API key".into());
        };
        if let Some(guard) = &self.spend_guard {
            guard
                .check_allowed("gemini", &self.model)
                .map_err(|blocked| blocked.to_string())?;
        }
        let batch = build_decisions_payload(&self.model, input);
        let fallback_in_tokens = ((batch.payload.to_string().len() / 4).max(1)) as u32;
        let resp = self
            .client
            .post(&self.endpoint)
            .header("x-goog-api-key", api_key)
            .json(&batch.payload)
            .send()
            .await
            .map_err(|e| format!("decisions request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("decisions HTTP {}", resp.status()));
        }
        let body: DecisionsResponse = resp
            .json()
            .await
            .map_err(|e| format!("invalid decisions response JSON: {e}"))?;
        if let Some(guard) = &self.spend_guard {
            let (in_tok, out_tok) = body
                .usage
                .as_ref()
                .map(|u| (u.input_tokens(fallback_in_tokens), u.output_tokens()))
                .unwrap_or((fallback_in_tokens, 0));
            guard.record_usage("gemini", &self.model, in_tok, 0, out_tok);
        }
        Ok(parse_decisions_answers(
            &body.answers,
            &batch.tool_keys,
            &batch.skill_keys,
            input.threshold,
            input.max_tools,
            input.max_skills,
        ))
    }
}

#[async_trait]
impl ToolSurfacer for GeminiDecisionSurfacer {
    async fn surface(&self, input: &SurfacingInput) -> SurfacingOutput {
        if input.tools.is_empty() && input.skills.is_empty() {
            return SurfacingOutput::default();
        }
        if !self.use_remote {
            return LocalKeywordSurfacer.surface(input).await;
        }
        match self.call_remote(input).await {
            Ok(out) => out,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    model = %self.model,
                    "tool surfacing: Gemini Decisions API unavailable — using local keyword fallback"
                );
                LocalKeywordSurfacer.surface(input).await
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct DecisionsResponse {
    #[serde(default)]
    answers: HashMap<String, NoulAnswer>,
    #[serde(default, alias = "usageMetadata", alias = "usage_metadata")]
    usage: Option<DecisionsUsage>,
}

#[derive(Debug, Deserialize)]
struct DecisionsUsage {
    #[serde(
        default,
        alias = "totalInputTokens",
        alias = "promptTokenCount",
        alias = "prompt_token_count",
        alias = "prompt_tokens"
    )]
    total_input_tokens: Option<u32>,
    #[serde(
        default,
        alias = "totalOutputTokens",
        alias = "candidatesTokenCount",
        alias = "candidates_token_count",
        alias = "completion_tokens"
    )]
    total_output_tokens: Option<u32>,
}

impl DecisionsUsage {
    fn input_tokens(&self, fallback: u32) -> u32 {
        self.total_input_tokens.unwrap_or(fallback)
    }

    fn output_tokens(&self) -> u32 {
        self.total_output_tokens.unwrap_or(0)
    }
}

#[derive(Debug, Deserialize)]
struct NoulAnswer {
    #[serde(default)]
    noul: f64,
}

struct DecisionsBatch {
    payload: Value,
    tool_keys: Vec<(String, String)>,
    skill_keys: Vec<(String, String)>,
}

fn build_decisions_payload(model: &str, input: &SurfacingInput) -> DecisionsBatch {
    let mut questions = Map::new();
    let mut tool_keys = Vec::with_capacity(input.tools.len());
    let mut skill_keys = Vec::with_capacity(input.skills.len());

    // Cap batch well under Gemini Decisions API's 1,000-question per-request limit.
    for (idx, tool) in input.tools.iter().take(400).enumerate() {
        let key = format!("t_{idx}");
        questions.insert(key.clone(), noul_question("tool", tool));
        tool_keys.push((key, tool.id.clone()));
    }
    for (idx, skill) in input.skills.iter().take(100).enumerate() {
        let key = format!("s_{idx}");
        questions.insert(key.clone(), noul_question("skill", skill));
        skill_keys.push((key, skill.id.clone()));
    }

    let prompt_input = format_decision_input(input);
    let payload = json!({
        "model": model,
        "input": prompt_input,
        "questions": Value::Object(questions),
    });
    DecisionsBatch {
        payload,
        tool_keys,
        skill_keys,
    }
}

fn noul_question(kind: &str, cand: &SurfacingCandidate) -> Value {
    let desc: String = cand.description.chars().take(180).collect();
    json!({
        "type": "noul",
        "instructions": format!(
            "Is this {kind} relevant to help answer or act on the user's latest message? {kind}='{}': {}",
            cand.id, desc
        ),
    })
}

fn format_decision_input(input: &SurfacingInput) -> String {
    if input.recent_context.is_empty() {
        return format!("Latest user message:\n{}", input.user_message);
    }
    format!(
        "Recent conversation context:\n{}\n\nLatest user message:\n{}",
        input.recent_context.join("\n"),
        input.user_message
    )
}

fn parse_decisions_answers(
    answers: &HashMap<String, NoulAnswer>,
    tool_keys: &[(String, String)],
    skill_keys: &[(String, String)],
    threshold: f64,
    max_tools: usize,
    max_skills: usize,
) -> SurfacingOutput {
    let tool_names = select_above_threshold(answers, tool_keys, threshold, max_tools);
    let skill_names = select_above_threshold(answers, skill_keys, threshold, max_skills);
    SurfacingOutput {
        tool_names,
        skill_names,
        used_fallback: false,
    }
}

fn select_above_threshold(
    answers: &HashMap<String, NoulAnswer>,
    keys: &[(String, String)],
    threshold: f64,
    limit: usize,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let mut hits: Vec<(f64, &str)> = keys
        .iter()
        .filter_map(|(key, id)| {
            let prob = answers.get(key)?.noul;
            (prob >= threshold).then_some((prob, id.as_str()))
        })
        .collect();
    hits.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(b.1))
    });
    hits.into_iter()
        .take(limit)
        .map(|(_, id)| id.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_decisions_server(status: u16, response_body: Value) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body_bytes = serde_json::to_vec(&response_body).unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let reason = if status == 200 { "OK" } else { "Error" };
                let head = format!(
                    "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body_bytes.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body_bytes).await;
                let _ = stream.flush().await;
            }
        });
        format!("http://{addr}/v1beta/decisions")
    }

    fn sample_input() -> SurfacingInput {
        SurfacingInput {
            user_message: "Remind me to pay rent and add a task".into(),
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
            threshold: 0.5,
            max_tools: 1,
            max_skills: 1,
        }
    }

    #[tokio::test]
    async fn selects_candidates_above_threshold_from_gemini_decision_2() {
        let endpoint = spawn_mock_decisions_server(
            200,
            json!({
                "answers": {
                    "t_0": { "type": "noul", "noul": 0.94, "confidence": 0.94 },
                    "t_1": { "type": "noul", "noul": 0.08, "confidence": 0.92 },
                    "s_0": { "type": "noul", "noul": 0.88, "confidence": 0.88 }
                }
            }),
        )
        .await;
        let surfacer = GeminiDecisionSurfacer::with_endpoint(
            endpoint,
            "gemini-decision-2".into(),
            Some("test-key".into()),
        );
        let out = surfacer.surface(&sample_input()).await;
        assert!(!out.used_fallback);
        assert_eq!(out.tool_names, vec!["liberado-life:life_create_task"]);
        assert_eq!(out.skill_names, vec!["brain-dump"]);
    }

    #[tokio::test]
    async fn falls_back_to_local_keyword_surfacer_on_http_error_or_missing_key() {
        let endpoint = spawn_mock_decisions_server(500, json!({"error": "boom"})).await;
        let surfacer = GeminiDecisionSurfacer::with_endpoint(
            endpoint,
            "gemini-decision-2".into(),
            Some("test-key".into()),
        );
        let out = surfacer.surface(&sample_input()).await;
        assert!(out.used_fallback);
        assert_eq!(out.tool_names, vec!["liberado-life:life_create_task"]);

        let keyless = GeminiDecisionSurfacer::with_endpoint(
            "http://127.0.0.1:9".into(),
            "gemini-decision-2".into(),
            None,
        );
        let out2 = keyless.surface(&sample_input()).await;
        assert!(out2.used_fallback);
        assert_eq!(out2.tool_names, vec!["liberado-life:life_create_task"]);
    }

    #[tokio::test]
    async fn spend_limit_blocks_remote_decisions_and_falls_back_locally() {
        let guard = Arc::new(SpendGuard::new_utc(
            vec![liberado_provider::SpendBucketRule {
                bucket: "gemini".into(),
                monthly_limit_usd: 0.01,
                reset_day: 25,
                safety_multiplier: 1.0,
            }],
            liberado_provider::PricingCatalog::default(),
            None,
        ));
        let endpoint = spawn_mock_decisions_server(
            200,
            json!({
                "answers": {
                    "t_0": { "type": "noul", "noul": 0.94 },
                    "t_1": { "type": "noul", "noul": 0.05 },
                    "s_0": { "type": "noul", "noul": 0.88 }
                },
                "usage": {
                    "total_input_tokens": 100_000,
                    "total_output_tokens": 0
                }
            }),
        )
        .await;
        let surfacer = GeminiDecisionSurfacer::with_endpoint(
            endpoint,
            "gemini-decision-2".into(),
            Some("test-key".into()),
        )
        .with_spend_guard(Arc::clone(&guard));

        // Call 1 succeeds and consumes 100k input tokens @ $0.10/1M = $0.01 -> hits $0.01 cap.
        let out1 = surfacer.surface(&sample_input()).await;
        assert!(!out1.used_fallback);
        assert!(guard.statuses()[0].blocked);

        // Call 2 must fall back locally without hitting the network.
        let out2 = surfacer.surface(&sample_input()).await;
        assert!(out2.used_fallback);
        assert_eq!(out2.tool_names, vec!["liberado-life:life_create_task"]);
    }
}
