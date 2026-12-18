//! Rules that keep lint suppressions from quietly becoming house style.
//!
//! ## Why a scanner
//!
//! A `#[allow(...)]` is a decision to turn a check off at one site. Nothing about it is visible
//! later: forty-five of them sit in production code, and a reader cannot tell which were argued
//! for and which were added to make a build go green. A lint that is silenced in the file it
//! governs is a lint that has stopped protecting anything, because the next author copies the
//! shape rather than the reason.
//!
//! The two suppressions named here are the ones that hide *structure*, not local noise:
//!
//! * `clippy::too_many_arguments` marks a function whose parameters should have been a type.
//!   Suppressing it is how an eleven-argument helper survives review.
//! * `dead_code` marks something that is not used. Suppressing it is how an unfinished path
//!   ships looking finished.
//!
//! Both are legitimate occasionally. Neither is legitimate as a default.
//!
//! ## What this gate does
//!
//! Every production suppression of either lint is recorded in [`KNOWN`], per file and per lint,
//! and the scanner asserts the inventory is *exactly* right — not "at most", exactly. So:
//!
//! * adding a suppression anywhere fails, until someone adds it to the table and says why;
//! * removing one fails too, until the entry is deleted, so paid-down debt leaves the list.
//!
//! That second half matters. A ratchet that only fails upward drifts into a stale document that
//! claims more debt than exists, and nobody trusts it enough to read it.
//!
//! ## Scope, and its limits
//!
//! Scanned: every `crates/*/src/**/*.rs`, above the first `#[cfg(test)]` in each file — the same
//! crude production/test split `subprocess_rules.rs` and `config_literal_rules.rs` use, and for
//! the same reason: parsing Rust is the alternative, and a heuristic that fails toward
//! over-strictness is noticed at once, while under-strictness is how the original problem
//! survived. Lines are stripped from `//` onward, so the rule can be documented in the files it
//! governs. A multi-line `#[allow(\n … \n)]` is still caught, because the needle is matched
//! anywhere in the code part of a line rather than only in an attribute on one line.
//!
//! One refinement the `#[cfg(test)]` cut cannot make: a test module pulled in with
//! `#[path = "…_tests.rs"]` carries no `#[cfg(test)]` inside itself, so it would be scanned as
//! production. Files whose *name* says they are tests (`*_tests.rs`, `tests.rs`,
//! `*_test_support.rs`) are therefore skipped. That is a naming convention rather than a
//! compiler fact, and it is the one place this gate can be fooled on purpose — which is why the
//! list below is checked for exact equality rather than only for growth.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The suppressions this gate governs, as they appear inside an `allow`/`expect` attribute.
const SUPPRESSIONS: &[&str] = &["clippy::too_many_arguments", "dead_code"];

/// Every production suppression that exists today: `(path, lint, count)`.
///
/// This is the debt list, not a baseline to be proud of. Raising an entry is the act the review
/// asked to be made visible; lowering one is always welcome.
const KNOWN: &[(&str, &str, usize)] = &[
    ("acp-bridge/src/coding_run.rs", "dead_code", 1),
    ("acp-bridge/src/wire.rs", "dead_code", 1),
    ("bootstrap/src/fallback_builder.rs", "dead_code", 1),
    ("bootstrap/src/lib.rs", "clippy::too_many_arguments", 3),
    (
        "cli/src/module_health_cmd.rs",
        "clippy::too_many_arguments",
        1,
    ),
    ("coder-agent/src/fanout.rs", "clippy::too_many_arguments", 3),
    ("coder-agent/src/gates.rs", "dead_code", 1),
    (
        "coder-agent/src/session_pack/attempt.rs",
        "clippy::too_many_arguments",
        1,
    ),
    (
        "coder-agent/src/session_pack/build.rs",
        "clippy::too_many_arguments",
        3,
    ),
    (
        "coder-agent/src/session_pack/intake.rs",
        "clippy::too_many_arguments",
        2,
    ),
    ("cost/src/journal.rs", "dead_code", 1),
    (
        "dispatcher/src/downgrade.rs",
        "clippy::too_many_arguments",
        1,
    ),
    (
        "executor/src/conversation_reserve.rs",
        "clippy::too_many_arguments",
        1,
    ),
    (
        "executor/src/risk_gated.rs",
        "clippy::too_many_arguments",
        1,
    ),
    (
        "harness-eval/src/engine.rs",
        "clippy::too_many_arguments",
        1,
    ),
    ("harness-eval/src/engine.rs", "dead_code", 1),
    (
        "harness-eval/src/legacy.rs",
        "clippy::too_many_arguments",
        1,
    ),
    (
        "heuristics-tuner/src/coder_scoring.rs",
        "clippy::too_many_arguments",
        1,
    ),
    ("life-mcp/src/main.rs", "clippy::too_many_arguments", 1),
    ("life/src/events.rs", "clippy::too_many_arguments", 2),
    // Legacy Markdown task-line helpers stay until the vault-era consolidation removes them.
    // Create and edit store task rows directly.
    ("life/src/tasks.rs", "dead_code", 3),
    (
        "main-agent/src/sessions.rs",
        "clippy::too_many_arguments",
        1,
    ),
    ("matrix/src/listener.rs", "clippy::too_many_arguments", 1),
    ("memory-store/src/note.rs", "clippy::too_many_arguments", 1),
    ("orchestrator/src/lib.rs", "clippy::too_many_arguments", 1),
    ("server/src/bindings.rs", "dead_code", 3),
    ("server/src/bindings_rows.rs", "dead_code", 1),
    ("server/src/state.rs", "dead_code", 1),
    ("server/src/t1_conformance.rs", "dead_code", 1),
    ("tui/src/render/chat.rs", "clippy::too_many_arguments", 3),
    ("tui/src/render/mod.rs", "dead_code", 3),
    ("webui/src/components/sidebar/mod.rs", "dead_code", 1),
    ("webui/src/main.rs", "dead_code", 1),
];

fn crates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/ parent")
        .to_path_buf()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Source lines above the first `#[cfg(test)]`, 1-based.
fn production_lines(source: &str) -> Vec<(usize, &str)> {
    let cut = source
        .lines()
        .position(|l| l.contains("#[cfg(test)]"))
        .unwrap_or(usize::MAX);
    source
        .lines()
        .enumerate()
        .take_while(|(i, _)| *i < cut)
        .map(|(i, l)| (i + 1, l))
        .collect()
}

/// Whether one production line suppresses `lint`, ignoring anything a `//` comments out.
fn suppresses(line: &str, lint: &str) -> bool {
    line.split("//").next().unwrap_or(line).contains(lint)
}

/// Count each governed suppression per file, keyed by path relative to `crates/`.
///
/// The key is normalised to `/` separators so a Windows run and a Linux run agree; the path is
/// what identifies a file, and a platform-dependent spelling would make the same inventory fail
/// on one host and pass on the other.
fn counts() -> BTreeMap<(String, &'static str), usize> {
    let mut found: BTreeMap<(String, &'static str), usize> = BTreeMap::new();
    let Ok(crates) = std::fs::read_dir(crates_dir()) else {
        return found;
    };
    for entry in crates.flatten() {
        let src = entry.path().join("src");
        if !src.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        for file in files {
            let name = file
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            // A `#[path]`-included test module carries no `#[cfg(test)]` of its own; its name is
            // the only thing that says what it is.
            if name.contains("test") {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&file) else {
                continue;
            };
            let relative = file
                .strip_prefix(crates_dir())
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            for (_, line) in production_lines(&source) {
                for lint in SUPPRESSIONS {
                    if suppresses(line, lint) {
                        *found.entry((relative.clone(), lint)).or_insert(0) += 1;
                    }
                }
            }
        }
    }
    found
}

/// Recorded entries that no longer describe reality, and live suppressions nobody recorded.
fn drift() -> Vec<String> {
    let actual = counts();
    let mut problems = Vec::new();
    for ((path, lint), count) in &actual {
        let recorded = KNOWN
            .iter()
            .find(|(p, l, _)| p == path && l == lint)
            .map(|(_, _, c)| *c);
        match recorded {
            None => problems.push(format!(
                "{path}: {count} new `{lint}` suppression(s) — either remove them, or record \
                 them in KNOWN with the reason they are worth keeping"
            )),
            Some(known) if known != *count => problems.push(format!(
                "{path}: `{lint}` recorded {known}, found {count} — the debt list must match \
                 the code exactly in both directions"
            )),
            Some(_) => {}
        }
    }
    for (path, lint, known) in KNOWN {
        if !actual.contains_key(&(path.to_string(), lint)) {
            problems.push(format!(
                "{path}: recorded {known} `{lint}` suppression(s), found none — delete the entry \
                 so the list stops claiming debt that has been paid"
            ));
        }
    }
    problems
}

#[test]
fn production_suppressions_match_the_recorded_debt_list() {
    let problems = drift();
    assert!(
        problems.is_empty(),
        "a lint suppression in production code is a decision to stop checking something. \
         This gate keeps those decisions visible instead of silent.\n{}",
        problems.join("\n")
    );
}

/// The scanner must be able to fail.
///
/// A checker that reports all-clean because its path handling or its test/production split is
/// wrong looks exactly like success, and this file's whole value is that it fails when someone
/// adds a suppression.
#[test]
fn the_scanner_actually_detects_a_suppression() {
    let sample = "#[allow(clippy::too_many_arguments)]\n\
                  fn wide(a: u8, b: u8) {}\n\
                  #[allow(dead_code)]\n\
                  fn unused() {}\n\
                  #[cfg(test)]\n\
                  mod tests {\n\
                  #[allow(dead_code)]\n\
                  fn fixture() {}\n\
                  }\n";
    let hits: Vec<(usize, &str)> = production_lines(sample)
        .into_iter()
        .flat_map(|(n, l)| {
            SUPPRESSIONS
                .iter()
                .filter(move |lint| suppresses(l, lint))
                .map(move |lint| (n, *lint))
        })
        .collect();
    assert_eq!(
        hits,
        vec![(1, "clippy::too_many_arguments"), (3, "dead_code"),],
        "the matcher must see both suppressions and must not see the one under #[cfg(test)]"
    );

    // A mention inside a comment must not trip it, or the rule cannot be documented in the files
    // it governs.
    let commented = "/// `#[allow(dead_code)]` used to sit here before the cleanup\n";
    assert!(
        production_lines(commented)
            .into_iter()
            .all(|(_, l)| !suppresses(l, "dead_code")),
        "a comment naming the lint must be allowed"
    );
}

/// A rule that scans nothing is vacuous. The workspace must actually have crates to scan, and
/// the scanner must actually reach Rust files inside them.
#[test]
fn the_scanner_reaches_real_sources() {
    let mut files = Vec::new();
    rust_files(&crates_dir().join("executor").join("src"), &mut files);
    assert!(
        !files.is_empty(),
        "the scanner found no Rust files under crates/executor/src — it would report every \
         suppression as clean"
    );
}
