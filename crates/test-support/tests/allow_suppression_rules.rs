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
//! Scanned: every `crates/*/src/**/*.rs`. A `#[cfg(test)]` item and its attached attributes are
//! skipped, then scanning resumes, so a test module declared in the middle of a production file
//! cannot hide later production allows. Attribute order does not matter: `#[allow(…)]` before
//! `#[cfg(test)]` is part of the same test-only item. A file whose inner attribute is
//! `#![cfg(test)]` is test code and is not scanned. Lines are stripped from `//` onward, so the
//! rule can be documented in the files it governs. A multi-line `#[allow(\n … \n)]` is still
//! caught, because the needle is matched anywhere in the code part of a line rather than only
//! in an attribute on one line.
//!
//! One refinement the `#[cfg(test)]` skip cannot make: a test module pulled in with
//! `#[path = "…_tests.rs"]` carries no `#[cfg(test)]` inside itself, so it would be scanned as
//! production. Files whose *name* says they are tests (`*_tests.rs`, `tests.rs`,
//! `*_test_support.rs`) are therefore skipped. That is a naming convention rather than a
//! compiler fact, and it is the one place this gate can be fooled on purpose — which is why the
//! list below is checked for exact equality rather than only for growth.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

/// The suppressions this gate governs, as they appear inside an `allow`/`expect` attribute.
const SUPPRESSIONS: &[&str] = &["clippy::too_many_arguments", "dead_code"];

/// Every production suppression that exists today: `(path, lint, count)`.
///
/// This is the debt list, not a baseline to be proud of. Raising an entry is the act the review
/// asked to be made visible; lowering one is always welcome.
const KNOWN: &[(&str, &str, usize)] = &[
    // Hidden after a mid-file `#[cfg(test)]` on `role_factory`; the production allow remains.
    ("acp-bridge/src/coding_run.rs", "dead_code", 1),
    ("acp-bridge/src/wire.rs", "dead_code", 1),
    ("bootstrap/src/fallback_builder.rs", "dead_code", 1),
    // Hidden after a mid-file `#[cfg(test)]` import; the three production allows remain.
    ("bootstrap/src/lib.rs", "clippy::too_many_arguments", 3),
    (
        "cli/src/module_health_cmd.rs",
        "clippy::too_many_arguments",
        1,
    ),
    ("coder-agent/src/fanout.rs", "clippy::too_many_arguments", 3),
    ("coder-agent/src/gates.rs", "dead_code", 1),
    // Hidden until the scan stopped cutting at the file's first test-module declaration.
    (
        "coder-agent/src/session_pack.rs",
        "clippy::too_many_arguments",
        1,
    ),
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
    ("memory-store/src/note.rs", "clippy::too_many_arguments", 1),
    // Test-only API base override; production composition still exposes the helper.
    ("notify/src/lib.rs", "dead_code", 1),
    ("orchestrator/src/lib.rs", "clippy::too_many_arguments", 1),
    ("server/src/bindings.rs", "dead_code", 3),
    // Hidden until the scan stopped cutting at `#[cfg(test)] mod t1_conformance`.
    ("server/src/lib.rs", "clippy::too_many_arguments", 2),
    ("server/src/state.rs", "dead_code", 1),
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

fn rust_parser() -> Parser {
    let mut parser = Parser::new();
    let language: tree_sitter::Language = tree_sitter_rust::LANGUAGE.into();
    parser
        .set_language(&language)
        .expect("load tree-sitter Rust grammar");
    parser
}

/// True when this attribute is the test-only cfg the old cut keyed on.
fn attr_is_cfg_test(text: &str) -> bool {
    text.contains("#[cfg(test)]") || text.contains("#![cfg(test)]")
}

fn file_is_cfg_test(node: Node, source: &[u8]) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|child| {
        child.kind() == "inner_attribute_item"
            && attr_is_cfg_test(child.utf8_text(source).unwrap_or_default())
    })
}

/// Row span of `node` and its attached attribute block when the item is compiled only under
/// `cfg(test)`.
///
/// tree-sitter-rust stores outer attributes as siblings of the item they apply to, not as
/// children. A parent such as `impl` therefore has `#[cfg(test)]` among its children whenever
/// one method is test-only; treating those child attributes as the parent's would hide every
/// production allow in the impl. The block is inspected backwards so attributes before
/// `#[cfg(test)]` (for example `#[allow(dead_code)]`) are part of the skipped span too.
fn cfg_test_span(node: Node, source: &[u8]) -> Option<(usize, usize)> {
    if node.kind() == "source_file" {
        return file_is_cfg_test(node, source)
            .then(|| (node.start_position().row, node.end_position().row));
    }
    let mut start = node.start_position().row;
    let mut is_test = false;
    let mut prev = node.prev_sibling();
    while let Some(sibling) = prev {
        match sibling.kind() {
            "attribute_item" => {
                start = start.min(sibling.start_position().row);
                is_test |= attr_is_cfg_test(sibling.utf8_text(source).unwrap_or_default());
                prev = sibling.prev_sibling();
            }
            "line_comment" | "block_comment" => prev = sibling.prev_sibling(),
            _ => break,
        }
    }
    is_test.then_some((start, node.end_position().row))
}

fn mark_rows(mask: &mut [bool], start: usize, end: usize) {
    for row in start..=end {
        if let Some(slot) = mask.get_mut(row) {
            *slot = true;
        }
    }
}

fn mark_cfg_test(node: Node, source: &[u8], mask: &mut [bool]) {
    if let Some((start, end)) = cfg_test_span(node, source) {
        mark_rows(mask, start, end);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        mark_cfg_test(child, source, mask);
    }
}

/// Lines that belong to a `#[cfg(test)]` item, including a whole `#![cfg(test)]` file.
fn cfg_test_mask(source: &str) -> Vec<bool> {
    let line_count = source.lines().count();
    let mut mask = vec![false; line_count];
    if line_count == 0 {
        return mask;
    }
    let tree = rust_parser()
        .parse(source, None)
        .expect("parse Rust source for the allow-suppression gate");
    mark_cfg_test(tree.root_node(), source.as_bytes(), &mut mask);
    mask
}

/// Production source lines, 1-based.
///
/// A `#[cfg(test)]` item is omitted and scanning continues after it. Cutting at the first
/// marker hid every later production allow, including files that declare a test module near
/// the top and keep production code below it.
fn production_lines(source: &str) -> Vec<(usize, &str)> {
    let mask = cfg_test_mask(source);
    source
        .lines()
        .enumerate()
        .filter(|(i, _)| !mask.get(*i).copied().unwrap_or(false))
        .map(|(i, line)| (i + 1, line))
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

fn suppression_hits(sample: &str) -> Vec<(usize, &'static str)> {
    production_lines(sample)
        .into_iter()
        .flat_map(|(n, line)| {
            SUPPRESSIONS
                .iter()
                .filter(move |lint| suppresses(line, lint))
                .map(move |lint| (n, *lint))
        })
        .collect()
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
    assert_eq!(
        suppression_hits(sample),
        vec![(1, "clippy::too_many_arguments"), (3, "dead_code")],
        "the matcher must see both suppressions and must not see the one under #[cfg(test)]"
    );

    // A mention inside a comment must not trip it, or the rule cannot be documented in the files
    // it governs.
    let commented = "/// `#[allow(dead_code)]` used to sit here before the cleanup\n";
    assert!(
        production_lines(commented)
            .into_iter()
            .all(|(_, line)| !suppresses(line, "dead_code")),
        "a comment naming the lint must be allowed"
    );
}

/// A test cfg in the middle of a file must not hide later production allows.
#[test]
fn a_mid_file_test_cfg_does_not_hide_later_production_allows() {
    let declared = "#[cfg(test)]\n\
                    mod tests;\n\
                    #[allow(dead_code)]\n\
                    fn unused() {}\n";
    assert_eq!(
        suppression_hits(declared),
        vec![(3, "dead_code")],
        "a test module declaration must not hide a later production allow"
    );

    let block = "#[cfg(test)]\n\
                 mod tests {\n\
                 #[allow(dead_code)]\n\
                 fn fixture() {}\n\
                 }\n\
                 #[allow(clippy::too_many_arguments)]\n\
                 fn wide(a: u8, b: u8) {}\n";
    assert_eq!(
        suppression_hits(block),
        vec![(6, "clippy::too_many_arguments")],
        "production after a test module block must still be counted"
    );

    let commented_marker = "#[allow(dead_code)] // exercised by #[cfg(test)]\n\
                            fn helper() {}\n";
    assert_eq!(
        suppression_hits(commented_marker),
        vec![(1, "dead_code")],
        "a comment that names #[cfg(test)] must not hide the allow on that line"
    );

    let test_file = "#![cfg(test)]\n\
                     #[allow(dead_code)]\n\
                     fn fixture() {}\n";
    assert!(
        suppression_hits(test_file).is_empty(),
        "a #![cfg(test)] file is test code and must stay out of the production inventory"
    );

    let impl_with_test_helper = "impl Wide {\n\
                                 #[allow(clippy::too_many_arguments)]\n\
                                 fn prod(&self, a: u8) {}\n\
                                 #[cfg(test)]\n\
                                 fn helper(&self) {}\n\
                                 }\n";
    assert_eq!(
        suppression_hits(impl_with_test_helper),
        vec![(2, "clippy::too_many_arguments")],
        "a cfg(test) method must not hide production allows in the same impl"
    );
}

/// Rust attributes are order-independent: `cfg(test)` must skip its whole attached block.
#[test]
fn cfg_test_skips_its_attached_attributes_in_any_order() {
    let cfg_first = "#[cfg(test)]\n\
                     #[allow(dead_code)]\n\
                     fn helper() {}\n";
    assert!(
        suppression_hits(cfg_first).is_empty(),
        "an allow after cfg(test) belongs to the test item: {:?}",
        suppression_hits(cfg_first)
    );

    let allow_first = "#[allow(dead_code)]\n\
                       #[cfg(test)]\n\
                       fn helper() {}\n";
    assert!(
        suppression_hits(allow_first).is_empty(),
        "an allow before cfg(test) belongs to the test item: {:?}",
        suppression_hits(allow_first)
    );

    let multiple_attrs = "#[allow(dead_code)]\n\
                          #[cfg(test)]\n\
                          #[allow(clippy::too_many_arguments)]\n\
                          fn helper(a: u8, b: u8) {}\n";
    assert!(
        suppression_hits(multiple_attrs).is_empty(),
        "every attribute attached to cfg(test) must be skipped: {:?}",
        suppression_hits(multiple_attrs)
    );

    let mixed = "#[allow(dead_code)]\n\
                 #[cfg(test)]\n\
                 fn helper() {}\n\
                 #[allow(dead_code)]\n\
                 fn prod() {}\n";
    assert_eq!(
        suppression_hits(mixed),
        vec![(4, "dead_code")],
        "skipping a test item must resume at the next production item"
    );

    let impl_methods = "impl Wide {\n\
                        #[allow(clippy::too_many_arguments)]\n\
                        #[cfg(test)]\n\
                        fn helper(&self, a: u8) {}\n\
                        #[allow(clippy::too_many_arguments)]\n\
                        fn prod(&self, a: u8) {}\n\
                        }\n";
    assert_eq!(
        suppression_hits(impl_methods),
        vec![(5, "clippy::too_many_arguments")],
        "test-method attributes must not hide or become production debt in an impl"
    );

    let trailing_comment = "#[allow(dead_code)]\n\
                            fn prod() {} // note\n\
                            #[allow(clippy::too_many_arguments)]\n\
                            #[cfg(test)]\n\
                            fn helper(a: u8, b: u8) {}\n";
    assert_eq!(
        suppression_hits(trailing_comment),
        vec![(1, "dead_code")],
        "a comment before the test attribute block must not mask the prior production item"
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
