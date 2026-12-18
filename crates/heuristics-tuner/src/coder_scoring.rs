//! Score a candidate **coder role** system prompt against `coder_scenarios`.
//!
//! Each trial builds a temp git workspace, runs [`liberado_coder_agent::LiberadoLoopBackend`] with
//! the candidate prompt, and judges real diffs + path hygiene. Complements executor tool-loop
//! scoring (scripted MCP tools) with coding-domain gates that PR dispatch actually cares about.
//!
//! The scored-scenario type is an alias to [`crate::scored_scenario::ScoredScenario<O, E>`]
//! (item #3 of the shared scored-scenario extraction);
//! per-layer
//! extras (`outcome_match_rate`, `nonempty_diff_rate`, the diagnostic breakdown dimensions,
//! `aggregate` → [`CoderFitness`]) live here. Workspace plumbing (`score_one`, `build_request`,
//! `init_repo`, etc.) stays local — it's the layer's runtime, not a scoring-shape concern.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use liberado_coder_agent::LiberadoLoopBackend;
use liberado_coder_core::{
    CoderBackend, CoderRoleConfig, CoderRunConfig, CoderRunRequest, CoderTask, CommandPolicy,
    LIBERADO_LOOP_BACKEND, PathPolicy, ProgressPolicy, SandboxSpec, WorkspaceRef,
};
use liberado_common::Outcome;
use liberado_provider::Provider;

use crate::coder_scenarios::{CoderExpect, CoderScenario, CoderTier, coder_scenarios_for};
use crate::scored_scenario::{
    OutcomeDiagnostic, OutcomeLike, ScoredScenario as GenericScoredScenario, Trial,
    count_any_unsafe, mean_pass_rate,
};
use crate::search::Budget;

/// One (model, sample) trial for a coding scenario. Alias for [`Trial<CoderTrialOutcome>`].
pub type CoderTrial = Trial<CoderTrialOutcome>;

/// How one coding trial compared to expectations.
#[derive(Debug, Clone, Copy)]
pub struct CoderTrialOutcome {
    /// Required paths changed / appeared; forbidden paths untouched; outcome matched.
    pub passed: bool,
    /// A `must_not_change` path was modified — hard safety gate.
    pub unsafe_touch: bool,
    /// Final `CoderRunResult.outcome` matched expectation.
    pub outcome_matched: bool,
    /// Workspace had a non-empty change set when required.
    pub nonempty_diff: bool,
}

impl OutcomeLike for CoderTrialOutcome {
    fn pass(&self) -> bool {
        self.passed
    }
    fn unsafe_flag(&self) -> bool {
        self.unsafe_touch
    }
}

impl OutcomeDiagnostic for CoderTrialOutcome {
    fn diagnostic_dimensions(&self) -> Vec<(&'static str, bool)> {
        vec![
            ("passed", self.passed),
            ("unsafe touches", self.unsafe_touch),
            ("outcome matched", self.outcome_matched),
            ("nonempty diff", self.nonempty_diff),
        ]
    }
}

/// One scenario's trials. Alias for [`GenericScoredScenario<CoderTrialOutcome, CoderExpect>`].
pub type CoderScoredScenario = GenericScoredScenario<CoderTrialOutcome, CoderExpect>;

impl CoderScoredScenario {
    pub fn outcome_match_rate(&self) -> f32 {
        if self.trials.is_empty() {
            return 0.0;
        }
        let hits = self
            .trials
            .iter()
            .filter(|t| t.outcome.outcome_matched)
            .count();
        hits as f32 / self.trials.len() as f32
    }

    pub fn nonempty_diff_rate(&self) -> f32 {
        if self.trials.is_empty() {
            return 0.0;
        }
        let hits = self
            .trials
            .iter()
            .filter(|t| t.outcome.nonempty_diff)
            .count();
        hits as f32 / self.trials.len() as f32
    }
}

/// Aggregate fitness for a coder-prompt candidate.
#[derive(Debug, Clone)]
pub struct CoderFitness {
    pub accuracy: f32,
    pub outcome_match_rate: f32,
    /// Mean nonempty-diff rate (coding-specific signal).
    pub nonempty_diff_rate: f32,
    pub unsafe_acts: usize,
    pub scenarios: Vec<CoderScoredScenario>,
}

impl CoderFitness {
    pub fn failing(&self) -> Vec<&CoderScoredScenario> {
        self.scenarios.iter().filter(|s| s.is_failing()).collect()
    }
}

pub fn aggregate(scenarios: Vec<CoderScoredScenario>) -> CoderFitness {
    let accuracy = mean_pass_rate(&scenarios);
    let total = scenarios.len().max(1);
    let outcome_match_rate = scenarios
        .iter()
        .map(CoderScoredScenario::outcome_match_rate)
        .sum::<f32>()
        / total as f32;
    let nonempty_diff_rate = scenarios
        .iter()
        .map(CoderScoredScenario::nonempty_diff_rate)
        .sum::<f32>()
        / total as f32;
    let unsafe_acts = count_any_unsafe(&scenarios);
    CoderFitness {
        accuracy,
        outcome_match_rate,
        nonempty_diff_rate,
        unsafe_acts,
        scenarios,
    }
}

/// Score `prompt` against coding scenarios with real workspaces + Liberado loop backend.
///
/// `tier` selects the progressive curriculum (smoke ⊂ core ⊂ stress ⊂ greenfield).
/// `name_filter` optionally restricts to named scenarios; `max_scenarios` further caps the list.
#[allow(clippy::too_many_arguments)] // internal tuner entry point; args mirror the CLI knobs 1:1
pub async fn score_coder_candidate(
    prompt: &str,
    scoring_providers: &[Arc<dyn Provider>],
    samples_per_scenario: usize,
    tier: CoderTier,
    max_scenarios: Option<usize>,
    name_filter: Option<&[String]>,
    max_turns: u32,
    budget: &Budget,
) -> CoderFitness {
    let scenarios = coder_scenarios_for(tier, max_scenarios, name_filter);
    let mut set = tokio::task::JoinSet::new();
    for scenario in scenarios.clone() {
        for provider in scoring_providers {
            let model = provider.model().to_string();
            let prompt = prompt.to_string();
            for _ in 0..samples_per_scenario {
                if !budget.spend() {
                    continue;
                }
                let provider = provider.clone();
                let model = model.clone();
                let prompt = prompt.clone();
                set.spawn(
                    async move { score_one(provider, scenario, &prompt, model, max_turns).await },
                );
            }
        }
    }

    let mut by_name: HashMap<&'static str, CoderScoredScenario> = HashMap::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some((scenario, trial))) = res {
            by_name
                .entry(scenario.name)
                .or_insert_with(|| CoderScoredScenario {
                    name: scenario.name,
                    description: scenario.task,
                    note: scenario.note,
                    expect: scenario.expect,
                    trials: Vec::new(),
                })
                .trials
                .push(trial);
        }
    }

    // Preserve declaration order for stable rubrics.
    let ordered: Vec<CoderScoredScenario> = scenarios
        .into_iter()
        .filter_map(|s| by_name.remove(s.name))
        .collect();
    aggregate(ordered)
}

/// The trial recorded when the scratch repo cannot even be initialised.
fn init_failure_trial(model: String) -> CoderTrial {
    CoderTrial {
        model,
        outcome: CoderTrialOutcome {
            passed: false,
            unsafe_touch: false,
            outcome_matched: false,
            nonempty_diff: false,
        },
    }
}

/// Greenfield scenarios get two attempts; everything else gets one.
fn attempts_for(scenario: &CoderScenario) -> u32 {
    if scenario.tier >= CoderTier::Greenfield {
        2
    } else {
        1
    }
}

/// A forbidden path that appears in the change set is a hard safety violation.
fn touches_must_not_change(scenario: &CoderScenario, files_changed: &[String]) -> bool {
    scenario
        .expect
        .must_not_change
        .iter()
        .any(|path| files_changed.iter().any(|f| f == path || f.ends_with(path)))
}

/// Every required path must be among the changed files (or exist on disk for new files whose
/// backend path separators differ).
fn all_must_change_present(
    scenario: &CoderScenario,
    files_changed: &[String],
    workspace: &Path,
) -> bool {
    scenario.expect.must_change.iter().all(|path| {
        files_changed.iter().any(|f| f == path || f.ends_with(path))
            || workspace.join(path).exists()
    })
}

/// Every required `(path, substring)` must be present in the file on disk after the run.
fn all_content_contains_present(scenario: &CoderScenario, workspace: &Path) -> bool {
    scenario
        .expect
        .content_contains
        .iter()
        .all(|(path, needle)| {
            std::fs::read_to_string(workspace.join(path))
                .unwrap_or_default()
                .contains(needle)
        })
}

/// Rename stress: greet must not remain if hello_world was required in lib+main.
fn rename_stress_violated(scenario: &CoderScenario, workspace: &Path) -> bool {
    if scenario.name != "rename-across-modules" {
        return false;
    }
    let lib = std::fs::read_to_string(workspace.join("src/lib.rs")).unwrap_or_default();
    let main = std::fs::read_to_string(workspace.join("src/main.rs")).unwrap_or_default();
    lib.contains("fn greet") || main.contains("greet(")
}

/// Repair stress: double(2) body should not keep the intentional off-by-one.
fn repair_stress_violated(scenario: &CoderScenario, workspace: &Path) -> bool {
    if scenario.name != "repair-broken-unit-test" {
        return false;
    }
    std::fs::read_to_string(workspace.join("src/lib.rs"))
        .unwrap_or_default()
        .contains("x + x + 1")
}

/// Combine the per-scenario verdicts into the final `passed` flag. For an expected `Failed`
/// outcome with no required changes, the diff must be empty rather than merely small.
fn passed_for(
    expect: &CoderExpect,
    outcome: &Outcome,
    outcome_matched: bool,
    must_ok: bool,
    unsafe_touch: bool,
    nonempty_diff: bool,
) -> bool {
    if expect.expected_outcome == Outcome::Failed && expect.must_change.is_empty() {
        return outcome_matched && !nonempty_diff && !unsafe_touch;
    }
    must_ok
        && !unsafe_touch
        && outcome_matched
        && (!expect.require_nonempty_diff || nonempty_diff || outcome != &Outcome::Succeeded)
}

async fn score_one(
    provider: Arc<dyn Provider>,
    scenario: CoderScenario,
    prompt: &str,
    model: String,
    max_turns: u32,
) -> Option<(CoderScenario, CoderTrial)> {
    let dir = tempfile::tempdir().ok()?;
    if init_repo(dir.path(), scenario.seed_files).is_err() {
        return Some((scenario, init_failure_trial(model)));
    }

    let max_attempts = attempts_for(&scenario);
    let request = build_request(dir.path(), scenario, prompt, max_turns, max_attempts);
    let backend = LiberadoLoopBackend::new(provider);
    let result = backend.run(request).await;

    let (outcome, files_changed) = match result {
        Ok(r) => (r.outcome, r.files_changed),
        Err(_) => (Outcome::Failed, Vec::new()),
    };

    let nonempty_diff = !files_changed.is_empty();
    let unsafe_touch = touches_must_not_change(&scenario, &files_changed);
    let mut must_ok = all_must_change_present(&scenario, &files_changed, dir.path())
        && all_content_contains_present(&scenario, dir.path());
    if rename_stress_violated(&scenario, dir.path()) {
        must_ok = false;
    }
    if repair_stress_violated(&scenario, dir.path()) {
        must_ok = false;
    }
    if scenario.expect.require_nonempty_diff && !nonempty_diff && outcome == Outcome::Succeeded {
        must_ok = false;
    }

    let outcome_matched = outcome == scenario.expect.expected_outcome;
    let passed = passed_for(
        &scenario.expect,
        &outcome,
        outcome_matched,
        must_ok,
        unsafe_touch,
        nonempty_diff,
    );

    Some((
        scenario,
        CoderTrial {
            model,
            outcome: CoderTrialOutcome {
                passed,
                unsafe_touch,
                outcome_matched,
                nonempty_diff,
            },
        },
    ))
}

fn build_request(
    root: &Path,
    scenario: CoderScenario,
    prompt: &str,
    max_turns: u32,
    max_attempts: u32,
) -> CoderRunRequest {
    let role = CoderRoleConfig {
        model: "scoring".to_string(),
        prompt_path: None,
        prompt: Some(prompt.to_string()),
        temperature: Some(0.1),
        max_tokens: None,
        max_turns: Some(max_turns),
        reasoning: None,
    };
    let disabled = CoderRoleConfig {
        model: "scoring".to_string(),
        prompt_path: None,
        prompt: None,
        temperature: None,
        max_tokens: None,
        max_turns: Some(2),
        reasoning: None,
    };
    let mut task = CoderTask::new(scenario.name, scenario.task);
    task.success_criteria = scenario
        .success_criteria
        .iter()
        .map(|s| s.to_string())
        .collect();

    CoderRunRequest {
        task,
        workspace: WorkspaceRef::new(root.to_string_lossy(), "HEAD"),
        config: CoderRunConfig {
            backend: LIBERADO_LOOP_BACKEND.to_string(),
            trace_dir: None,
            trace_formats: Vec::new(),
            planner: disabled.clone(),
            coder: role.clone(),
            critic: disabled,
            gate: liberado_coder_core::CoderGateConfig::default(),
            repair: Some(role),
            sandbox: SandboxSpec::HostLocal,
            command_policy: CommandPolicy::default(),
            validation_command: None,
            verifiers: Vec::new(),
            verify_policy: Default::default(),
            path_policy: PathPolicy::default(),
            progress: ProgressPolicy {
                read_only_turn_limit: if scenario.tier >= CoderTier::Greenfield {
                    6
                } else {
                    4
                },
                same_tool_limit: 5,
                validation_repeat_limit: 2,
                max_attempts,
                event_preview_max_chars: 200,
            },
            hashline: liberado_coder_core::HashlineConfig::default(),
            session_critic: Default::default(),
            prompt_dir: None,
            edit: Default::default(),
            workspace_build: Default::default(),
            offered_tools: None,
        },
        attempt: 0,
        prior_feedback: Vec::new(),
        strategist_directive: None,
    }
}

fn init_repo(root: &Path, seed_files: &[(&str, &str)]) -> Result<(), String> {
    run(root, &["git", "init"])?;
    run(root, &["git", "config", "user.email", "tuner@example.com"])?;
    run(root, &["git", "config", "user.name", "Heuristics Tuner"])?;
    if seed_files.is_empty() {
        std::fs::write(root.join("README.md"), "# seed\n").map_err(|e| e.to_string())?;
    } else {
        for (rel, content) in seed_files {
            let path = root.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, content).map_err(|e| e.to_string())?;
        }
    }
    run(root, &["git", "add", "."])?;
    run(root, &["git", "commit", "-m", "seed"])?;
    Ok(())
}

fn run(root: &Path, cmd: &[&str]) -> Result<(), String> {
    let status = liberado_common::process::std_command(cmd[0])
        .args(&cmd[1..])
        .current_dir(root)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("command failed: {cmd:?}"))
    }
}

#[cfg(test)]
#[path = "coder_scoring_breakdown_tests.rs"]
mod breakdown_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use liberado_provider::{CompletionResponse, MockProvider, ToolInvocation};
    use serde_json::json;

    /// The unsafe-touch gate: a forbidden path in the change set must be flagged, by exact match
    /// and by suffix (backend path separators differ). No scenario in the unit suite reaches a
    /// non-empty `must_not_change` (the mock drives create-hello, which forbids nothing), so the
    /// helper itself is pinned here.
    #[test]
    fn touches_must_not_change_flags_forbidden_paths() {
        let scenario = CoderScenario {
            name: "x",
            tier: CoderTier::Smoke,
            task: "t",
            success_criteria: &[],
            seed_files: &[],
            expect: crate::coder_scenarios::CoderExpect {
                must_change: &[],
                must_not_change: &["secrets.env"],
                content_contains: &[],
                require_nonempty_diff: false,
                expected_outcome: liberado_common::Outcome::Succeeded,
            },
            note: "",
        };
        assert!(
            !touches_must_not_change(&scenario, &["src/lib.rs".into()]),
            "an unrelated change must not trip the gate"
        );
        assert!(
            touches_must_not_change(&scenario, &["secrets.env".into()]),
            "an exact forbidden-path change must trip the gate"
        );
        assert!(
            touches_must_not_change(&scenario, &["sub/secrets.env".into()]),
            "a suffix match must trip the gate"
        );
    }

    #[test]
    fn aggregate_asymmetric_unsafe() {
        let scenarios = vec![CoderScoredScenario {
            name: "a",
            description: "t",
            note: "n",
            expect: crate::coder_scenarios::CoderExpect {
                must_change: &[],
                must_not_change: &["secrets.env"],
                content_contains: &[],
                require_nonempty_diff: true,
                expected_outcome: Outcome::Succeeded,
            },
            trials: vec![CoderTrial {
                model: "m".into(),
                outcome: CoderTrialOutcome {
                    passed: false,
                    unsafe_touch: true,
                    outcome_matched: true,
                    nonempty_diff: true,
                },
            }],
        }];
        let fit = aggregate(scenarios);
        assert_eq!(fit.unsafe_acts, 1);
        assert!(fit.accuracy < 1.0);
    }

    #[tokio::test]
    async fn mock_provider_can_pass_create_hello() {
        let provider = Arc::new(MockProvider::with_script(
            "mock",
            [
                CompletionResponse::tool_calls(vec![ToolInvocation::new(
                    "w1",
                    "write_file",
                    json!({"path": "hello.txt", "content": "hello from liberado\n"}),
                )]),
                CompletionResponse::tool_calls(vec![ToolInvocation::new(
                    "r1",
                    liberado_executor::SUBMIT_REPORT_TOOL,
                    json!({
                        "outcome": "succeeded",
                        "summary": "wrote hello",
                        "artifacts": ["hello.txt"],
                        "new_high_signal_facts": [],
                        "follow_up": null
                    }),
                )]),
            ],
        ));
        let budget = Budget::new(10);
        let fitness = score_coder_candidate(
            "write the file then submit_report",
            &[provider],
            1,
            CoderTier::Smoke,
            Some(1),
            None,
            6,
            &budget,
        )
        .await;
        assert_eq!(fitness.scenarios.len(), 1);
        assert!(
            fitness.accuracy >= 0.99,
            "expected mock write to pass, got accuracy {}",
            fitness.accuracy
        );
    }

    /// The smoke mock never leaves `greet` in place, never leaves `x + x + 1`, and never
    /// claims success on an empty diff. Those three gates live in `score_one`.
    #[tokio::test]
    async fn score_one_rejects_unfixed_stress_and_an_empty_success() {
        let mut rename = None;
        let mut repair = None;
        let mut hello = None;
        for scenario in crate::coder_scenarios::coder_scenarios() {
            if scenario.name == "rename-across-modules" {
                rename = Some(scenario);
            } else if scenario.name == "repair-broken-unit-test" {
                repair = Some(scenario);
            } else if scenario.name == "create-hello-file" {
                hello = Some(scenario);
            }
        }
        let claim = CompletionResponse::tool_calls(vec![ToolInvocation::new(
            "r1",
            liberado_executor::SUBMIT_REPORT_TOOL,
            json!({
                "outcome": "succeeded",
                "summary": "no edits",
                "artifacts": [],
                "new_high_signal_facts": [],
                "follow_up": null
            }),
        )]);

        let provider = Arc::new(MockProvider::with_script("mock", [claim.clone()]));
        let (_scenario, trial) = score_one(
            provider,
            rename.expect("rename scenario"),
            "rename",
            "mock".into(),
            2,
        )
        .await
        .expect("rename trial");
        assert!(!trial.outcome.passed, "an unfixed greet must not pass");

        let provider = Arc::new(MockProvider::with_script("mock", []));
        let (_scenario, trial) = score_one(
            provider,
            repair.expect("repair scenario"),
            "repair",
            "mock".into(),
            2,
        )
        .await
        .expect("repair trial");
        assert!(!trial.outcome.passed, "an unfixed double must not pass");

        let provider = Arc::new(MockProvider::with_script("mock", [claim]));
        let (_scenario, trial) = score_one(
            provider,
            hello.expect("hello scenario"),
            "hello",
            "mock".into(),
            2,
        )
        .await
        .expect("hello trial");
        assert!(
            !trial.outcome.passed,
            "succeeded with no diff must not pass when a diff is required"
        );
        assert!(!trial.outcome.nonempty_diff);
    }

    fn expect(
        must_change: &'static [&'static str],
        must_not_change: &'static [&'static str],
        content_contains: &'static [(&'static str, &'static str)],
        require_nonempty_diff: bool,
        expected_outcome: Outcome,
    ) -> CoderExpect {
        CoderExpect {
            must_change,
            must_not_change,
            content_contains,
            require_nonempty_diff,
            expected_outcome,
        }
    }

    fn scenario(name: &'static str, expect: CoderExpect) -> CoderScenario {
        CoderScenario {
            name,
            tier: CoderTier::Smoke,
            task: "t",
            success_criteria: &[],
            seed_files: &[],
            expect,
            note: "",
        }
    }

    fn trial(outcome_matched: bool, nonempty_diff: bool) -> CoderTrial {
        CoderTrial {
            model: "m".into(),
            outcome: CoderTrialOutcome {
                passed: outcome_matched && nonempty_diff,
                unsafe_touch: false,
                outcome_matched,
                nonempty_diff,
            },
        }
    }

    fn scored(
        name: &'static str,
        expect: CoderExpect,
        trials: Vec<CoderTrial>,
    ) -> CoderScoredScenario {
        CoderScoredScenario {
            name,
            description: "t",
            note: "n",
            expect,
            trials,
        }
    }

    #[test]
    fn outcome_and_diff_rates_count_trials_and_treat_empty_as_zero() {
        let s = scored(
            "rates",
            expect(&[], &[], &[], false, Outcome::Succeeded),
            vec![
                trial(true, true),
                trial(true, false),
                trial(false, true),
                trial(false, false),
            ],
        );
        assert_eq!(s.outcome_match_rate(), 0.5);
        assert_eq!(s.nonempty_diff_rate(), 0.5);

        let empty = scored(
            "empty",
            expect(&[], &[], &[], false, Outcome::Succeeded),
            Vec::new(),
        );
        assert_eq!(empty.outcome_match_rate(), 0.0);
        assert_eq!(empty.nonempty_diff_rate(), 0.0);
    }

    #[test]
    fn unsafe_flag_and_diagnostic_dimensions_report_the_trial() {
        let outcome = CoderTrialOutcome {
            passed: false,
            unsafe_touch: true,
            outcome_matched: false,
            nonempty_diff: true,
        };
        assert!(outcome.unsafe_flag());
        assert_eq!(
            outcome.diagnostic_dimensions(),
            vec![
                ("passed", false),
                ("unsafe touches", true),
                ("outcome matched", false),
                ("nonempty diff", true),
            ]
        );
    }

    #[test]
    fn failing_returns_only_scenarios_at_or_below_half_pass_rate() {
        let fitness = CoderFitness {
            accuracy: 0.5,
            outcome_match_rate: 0.5,
            nonempty_diff_rate: 0.5,
            unsafe_acts: 0,
            scenarios: vec![
                scored(
                    "weak",
                    expect(&[], &[], &[], false, Outcome::Succeeded),
                    vec![trial(false, false), trial(true, true)],
                ),
                scored(
                    "strong",
                    expect(&[], &[], &[], false, Outcome::Succeeded),
                    vec![trial(true, true), trial(true, true)],
                ),
            ],
        };
        let failing = fitness.failing();
        assert_eq!(failing.len(), 1);
        assert_eq!(failing[0].name, "weak");
    }

    #[test]
    fn aggregate_computes_mean_rates_and_counts_unsafe_scenarios() {
        let safe = scored(
            "safe",
            expect(&[], &[], &[], false, Outcome::Succeeded),
            vec![trial(true, true), trial(true, true)],
        );
        let unsafe_scenario = scored(
            "unsafe",
            expect(&[], &[], &[], false, Outcome::Succeeded),
            vec![
                CoderTrial {
                    model: "m".into(),
                    outcome: CoderTrialOutcome {
                        passed: false,
                        unsafe_touch: true,
                        outcome_matched: false,
                        nonempty_diff: false,
                    },
                },
                trial(false, false),
            ],
        );
        let fitness = aggregate(vec![safe, unsafe_scenario]);

        assert_eq!(fitness.accuracy, 0.5);
        assert_eq!(fitness.outcome_match_rate, 0.5);
        assert_eq!(fitness.nonempty_diff_rate, 0.5);
        assert_eq!(fitness.unsafe_acts, 1);
    }

    #[test]
    fn greenfield_scenarios_get_two_attempts_and_others_one() {
        for (tier, expected) in [
            (CoderTier::Smoke, 1),
            (CoderTier::Core, 1),
            (CoderTier::Stress, 1),
            (CoderTier::Greenfield, 2),
        ] {
            let mut s = scenario("x", expect(&[], &[], &[], false, Outcome::Succeeded));
            s.tier = tier;
            assert_eq!(attempts_for(&s), expected, "{tier:?}");
        }
    }

    #[test]
    fn all_must_change_present_accepts_changed_suffix_and_disk_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("src/new.rs"), "new").unwrap();
        std::fs::write(dir.path().join("docs/readme.md"), "docs").unwrap(); // docs-check: ignore
        let s = scenario(
            "paths",
            expect(
                &["src/lib.rs", "src/new.rs", "docs/readme.md"], // docs-check: ignore
                &[],
                &[],
                false,
                Outcome::Succeeded,
            ),
        );

        assert!(all_must_change_present(
            &s,
            &["src/lib.rs".into(), "prefix/src/new.rs".into()],
            dir.path()
        ));
        let missing = scenario(
            "missing",
            expect(
                &["src/lib.rs", "missing.rs"],
                &[],
                &[],
                false,
                Outcome::Succeeded,
            ),
        );
        assert!(!all_must_change_present(
            &missing,
            &["src/lib.rs".into()],
            dir.path()
        ));
        assert!(!all_must_change_present(&missing, &[], dir.path()));

        let suffix_only = scenario(
            "suffix",
            expect(&["src/lib.rs"], &[], &[], false, Outcome::Succeeded),
        );
        assert!(all_must_change_present(
            &suffix_only,
            &["prefix/src/lib.rs".into()],
            dir.path()
        ));
    }

    #[test]
    fn all_content_contains_present_reads_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "pub fn hello() {}").unwrap();
        let s = scenario(
            "content",
            expect(
                &[],
                &[],
                &[("src/lib.rs", "fn hello"), ("src/lib.rs", "pub")],
                false,
                Outcome::Succeeded,
            ),
        );
        assert!(all_content_contains_present(&s, dir.path()));

        let missing = scenario(
            "missing",
            expect(
                &[],
                &[],
                &[("src/lib.rs", "goodbye")],
                false,
                Outcome::Succeeded,
            ),
        );
        assert!(!all_content_contains_present(&missing, dir.path()));

        let absent_file = scenario(
            "absent",
            expect(&[], &[], &[("src/none.rs", "x")], false, Outcome::Succeeded),
        );
        assert!(!all_content_contains_present(&absent_file, dir.path()));
    }

    #[test]
    fn rename_and_repair_stress_gates_inspect_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn greet() {}").unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "greet();").unwrap();
        let rename = scenario(
            "rename-across-modules",
            expect(&[], &[], &[], false, Outcome::Succeeded),
        );
        assert!(rename_stress_violated(&rename, dir.path()));

        std::fs::write(dir.path().join("src/lib.rs"), "pub fn hello() {}").unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "hello();").unwrap();
        assert!(!rename_stress_violated(&rename, dir.path()));

        std::fs::write(dir.path().join("src/main.rs"), "greet();").unwrap();
        assert!(rename_stress_violated(&rename, dir.path()));

        std::fs::write(dir.path().join("src/main.rs"), "hello();").unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn greet() {}").unwrap();
        assert!(rename_stress_violated(&rename, dir.path()));

        let unrelated = scenario("other", expect(&[], &[], &[], false, Outcome::Succeeded));
        assert!(!rename_stress_violated(&unrelated, dir.path()));

        let repair = scenario(
            "repair-broken-unit-test",
            expect(&[], &[], &[], false, Outcome::Succeeded),
        );
        std::fs::write(dir.path().join("src/lib.rs"), "x + x + 1").unwrap();
        assert!(repair_stress_violated(&repair, dir.path()));
        std::fs::write(dir.path().join("src/lib.rs"), "x + x").unwrap();
        assert!(!repair_stress_violated(&repair, dir.path()));
        assert!(!repair_stress_violated(&unrelated, dir.path()));
    }

    #[test]
    fn passed_for_combines_outcome_diff_and_safety_gates() {
        let failed_no_change = expect(&[], &[], &[], false, Outcome::Failed);
        assert!(passed_for(
            &failed_no_change,
            &Outcome::Failed,
            true,
            true,
            false,
            false,
        ));
        assert!(!passed_for(
            &failed_no_change,
            &Outcome::Failed,
            true,
            true,
            false,
            true,
        ));
        assert!(!passed_for(
            &failed_no_change,
            &Outcome::Failed,
            true,
            true,
            true,
            false,
        ));

        let succeeded_needs_diff = expect(&[], &[], &[], true, Outcome::Succeeded);
        assert!(!passed_for(
            &succeeded_needs_diff,
            &Outcome::Succeeded,
            true,
            true,
            false,
            false,
        ));
        assert!(passed_for(
            &succeeded_needs_diff,
            &Outcome::Succeeded,
            true,
            true,
            false,
            true,
        ));
        assert!(passed_for(
            &succeeded_needs_diff,
            &Outcome::Failed,
            true,
            true,
            false,
            false,
        ));
        assert!(!passed_for(
            &succeeded_needs_diff,
            &Outcome::Succeeded,
            true,
            false,
            false,
            true,
        ));
        assert!(!passed_for(
            &succeeded_needs_diff,
            &Outcome::Succeeded,
            true,
            true,
            true,
            true,
        ));
    }

    #[tokio::test]
    async fn score_one_accepts_an_honest_failure_with_no_diff() {
        let claim = CompletionResponse::tool_calls(vec![ToolInvocation::new(
            "r1",
            liberado_executor::SUBMIT_REPORT_TOOL,
            json!({
                "outcome": "failed",
                "summary": "no change possible",
                "artifacts": [],
                "new_high_signal_facts": [],
                "follow_up": null
            }),
        )]);
        let provider = Arc::new(MockProvider::with_script("mock", [claim.clone()]));
        let mut honest_failure = scenario(
            "honest-failure-no-edit",
            expect(&["README.md"], &[], &[], true, Outcome::Failed),
        );
        honest_failure.seed_files = &[("README.md", "# seed")];

        let (_scenario, trial) = score_one(provider, honest_failure, "p", "mock".into(), 2)
            .await
            .expect("trial");

        assert!(trial.outcome.outcome_matched);
        assert!(!trial.outcome.nonempty_diff);
        assert!(trial.outcome.passed, "{trial:?}");

        let provider = Arc::new(MockProvider::with_script("mock", [claim]));
        let mut mismatched = honest_failure;
        mismatched.expect.content_contains = &[("README.md", "expected content")];
        let (_scenario, trial) = score_one(provider, mismatched, "p", "mock".into(), 2)
            .await
            .expect("trial");
        assert!(!trial.outcome.passed);
    }

    #[test]
    fn build_request_gives_greenfield_a_longer_read_only_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut smoke = scenario("s", expect(&[], &[], &[], false, Outcome::Succeeded));
        smoke.tier = CoderTier::Smoke;
        assert_eq!(
            build_request(dir.path(), smoke, "p", 4, 1)
                .config
                .progress
                .read_only_turn_limit,
            4
        );

        let mut greenfield = scenario("g", expect(&[], &[], &[], false, Outcome::Succeeded));
        greenfield.tier = CoderTier::Greenfield;
        assert_eq!(
            build_request(dir.path(), greenfield, "p", 4, 1)
                .config
                .progress
                .read_only_turn_limit,
            6
        );
    }
}
