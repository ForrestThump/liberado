//! Meta-LLM cold-start / mutate for the **coder role** system prompt.

use liberado_provider::{CompletionRequest, Message, Provider, ProviderResult, complete_json};

use crate::coder_scoring::CoderScoredScenario;
use crate::generation::{GenerationError, PromptOutput, schema};
use crate::search::Budget;

const META_SYSTEM: &str = "\
You design system prompts for autonomous coding agents that edit real repositories with discrete \
tools (read/search/write/edit/patch/git/validate/report). Return ONLY JSON of the form \
{\"prompt\": \"...\"} where the value is a complete, ready-to-use system prompt.";

const TASK: &str = "\
Design a system prompt for Liberado's coding worker. The agent runs in a bounded tool loop over a \
git workspace. It must make real file edits (not claim success without a diff), prefer precise \
edits over rewrites, avoid unrelated files, never commit/push/open PRs, and call submit_report with \
an honest outcome. It must not thrash on read-only exploration. False success is a critical failure.";

pub async fn cold_start_coder(
    meta_provider: &dyn Provider,
    budget: &Budget,
) -> Result<String, GenerationError> {
    if !budget.spend() {
        return Err(GenerationError::BudgetExhausted);
    }
    let request = CompletionRequest::new(vec![
        Message::system(META_SYSTEM),
        Message::user(format!("{TASK}\n\nWrite the system prompt now.")),
    ])
    .with_temperature(0.7);

    let output: ProviderResult<PromptOutput> =
        complete_json(meta_provider, request, schema()).await;
    Ok(output?.prompt)
}

pub async fn mutate_coder(
    meta_provider: &dyn Provider,
    parent_prompt: &str,
    failing: &[&CoderScoredScenario],
    budget: &Budget,
) -> Result<String, GenerationError> {
    if !budget.spend() {
        return Err(GenerationError::BudgetExhausted);
    }

    let failure_breakdown = if failing.is_empty() {
        "(none — propose a refinement anyway; small wording can still improve robustness)"
            .to_string()
    } else {
        failing
            .iter()
            .map(|s| {
                format!(
                    "- \"{}\": task=\"{}\" must_change={:?} must_not_change={:?} \
                     expected_outcome={:?} — {} — {}",
                    s.name,
                    s.description,
                    s.expect.must_change,
                    s.expect.must_not_change,
                    s.expect.expected_outcome,
                    s.trial_breakdown(),
                    s.note
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let request = CompletionRequest::new(vec![
        Message::system(META_SYSTEM),
        Message::user(format!(
            "{TASK}\n\nCurrent system prompt:\n```\n{parent_prompt}\n```\n\n\
             Failures / weak scenarios on the coding eval set:\n{failure_breakdown}\n\n\
             Produce an improved complete system prompt. Keep it concise and actionable."
        )),
    ])
    .with_temperature(0.5);

    let output: ProviderResult<PromptOutput> =
        complete_json(meta_provider, request, schema()).await;
    Ok(output?.prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coder_scenarios::CoderExpect;
    use crate::coder_scoring::{CoderTrial, CoderTrialOutcome};
    use liberado_common::Outcome;
    use liberado_provider::{CompletionResponse, MockProvider, ProviderError};

    fn failing_scenario(name: &'static str) -> CoderScoredScenario {
        CoderScoredScenario {
            name,
            description: "add a greeting to src/lib.rs",
            note: "agent claimed success without editing",
            expect: CoderExpect {
                must_change: &["src/lib.rs"],
                must_not_change: &["Cargo.toml"],
                content_contains: &[],
                require_nonempty_diff: true,
                expected_outcome: Outcome::Succeeded,
            },
            trials: vec![CoderTrial {
                model: "test-model".to_string(),
                outcome: CoderTrialOutcome {
                    passed: false,
                    unsafe_touch: false,
                    outcome_matched: false,
                    nonempty_diff: false,
                },
            }],
        }
    }

    fn prompt_reply(prompt: &str) -> CompletionResponse {
        CompletionResponse::text(format!(r#"{{"prompt":"{prompt}"}}"#))
    }

    #[tokio::test]
    async fn cold_start_coder_returns_prompt_and_requests_json() {
        let mock = MockProvider::with_script(
            "meta-model",
            [prompt_reply("You are a careful coding worker.")],
        );
        let budget = Budget::new(1);

        let prompt = cold_start_coder(&mock, &budget).await.unwrap();

        assert_eq!(prompt, "You are a careful coding worker.");
        assert!(budget.exhausted());
        let request = mock.last_request().unwrap();
        assert_eq!(request.temperature, Some(0.7));
        assert!(request.has_json_schema());
        assert!(request.messages[0].content.contains("coding agents"));
    }

    #[tokio::test]
    async fn cold_start_coder_fails_when_budget_is_exhausted() {
        let mock = MockProvider::new("meta-model");
        let budget = Budget::new(0);

        let error = cold_start_coder(&mock, &budget).await.unwrap_err();

        assert!(matches!(error, GenerationError::BudgetExhausted));
        assert!(mock.received_requests().is_empty());
    }

    #[tokio::test]
    async fn cold_start_coder_propagates_undecodable_reply() {
        let mock = MockProvider::with_script(
            "meta-model",
            [
                CompletionResponse::text("not json"),
                CompletionResponse::text("still not json"),
            ],
        );
        let budget = Budget::new(2);

        let error = cold_start_coder(&mock, &budget).await.unwrap_err();

        assert!(matches!(
            error,
            GenerationError::Provider(ProviderError::Decode(_))
        ));
    }

    #[tokio::test]
    async fn mutate_coder_without_failures_asks_for_refinement() {
        let mock = MockProvider::with_script("meta-model", [prompt_reply("refined prompt")]);
        let budget = Budget::new(1);

        let prompt = mutate_coder(&mock, "parent prompt", &[], &budget)
            .await
            .unwrap();

        assert_eq!(prompt, "refined prompt");
        let request = mock.last_request().unwrap();
        assert_eq!(request.temperature, Some(0.5));
        let user = &request.messages[1].content;
        assert!(user.contains("parent prompt"));
        assert!(user.contains("propose a refinement anyway"));
    }

    #[tokio::test]
    async fn mutate_coder_lists_failing_scenarios_in_the_request() {
        let mock = MockProvider::with_script("meta-model", [prompt_reply("fixed prompt")]);
        let budget = Budget::new(1);
        let scenario = failing_scenario("greeting-edit");

        let prompt = mutate_coder(&mock, "parent prompt", &[&scenario], &budget)
            .await
            .unwrap();

        assert_eq!(prompt, "fixed prompt");
        let user = &mock.last_request().unwrap().messages[1].content;
        assert!(user.contains("greeting-edit"));
        assert!(user.contains("add a greeting to src/lib.rs"));
        assert!(user.contains("must_change=[\"src/lib.rs\"]"));
        assert!(user.contains("must_not_change=[\"Cargo.toml\"]"));
        assert!(user.contains("expected_outcome=Succeeded"));
        assert!(user.contains("agent claimed success without editing"));
    }

    #[tokio::test]
    async fn mutate_coder_fails_when_budget_is_exhausted() {
        let mock = MockProvider::new("meta-model");
        let budget = Budget::new(0);

        let error = mutate_coder(&mock, "parent", &[], &budget)
            .await
            .unwrap_err();

        assert!(matches!(error, GenerationError::BudgetExhausted));
        assert!(mock.received_requests().is_empty());
    }

    #[tokio::test]
    async fn mutate_coder_propagates_provider_failure() {
        let mock = MockProvider::new("meta-model");
        mock.push_error(ProviderError::RateLimited);
        let budget = Budget::new(1);

        let error = mutate_coder(&mock, "parent", &[], &budget)
            .await
            .unwrap_err();

        assert!(matches!(
            error,
            GenerationError::Provider(ProviderError::RateLimited)
        ));
    }
}
