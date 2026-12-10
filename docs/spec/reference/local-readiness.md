---
kind: reference
status: active
authority: normative
domain: ci
canonical_for: local-readiness
open_items: false
last_verified: 2026-12-10
---

# Local readiness

`just push` is the feature-branch push command on Windows and Debian. It runs `just ready`,
verifies the final receipt, and pushes without requiring Windows CI on feature branches.
`just push-main` runs full local CI (`just ci`, including native Windows checks on Windows hosts)
before `just ready` and push, for changes landing on `main`.

`just ready` checks formatting, locked metadata, the cyclomatic diff gate, documentation
contracts, and the exact Linux CRAP diff gate (plus default-member Clippy and changed-package
tests on Linux hosts). `module-health` is manual-only and is no longer part of `just ci`,
`just ready`, or GitHub Actions. Success writes `.liberado/ready.json`.

The default workspace (`default-members` in `Cargo.toml`) excludes the coding pack
(`coder-*`, `acp-bridge`, `harness-eval`, `heuristics-tuner`), sidecars (`sysmap*`,
`provider-free-proxy`), and WASM-only `webui`. That is a build-time decision; the coding pack is
not frozen. Per-PR GitHub Actions run Linux-only against default members. Windows CI
(`test-windows`) and the full workspace + `--features coding` check (`coding-pack`) run on pushes
to `main` and `develop`, and on manual dispatch; automated nightly Windows CI is documented in
`docs/roadmap.md` as a follow-up.

Full CI writes `.liberado/ci-ready.json`. The exact Linux CRAP check writes
`.liberado/crap-linux-ready.json`. Each receipt stores `completed_at` as UTC RFC 3339.
Whole seconds use an explicit `+00:00` offset. A fractional second is written in groups of
three digits. The final receipt binds the current commit, tracked changes, and untracked files.
A commit, amend, merge, rebase, conflict resolution, or content change makes it stale.

`just ready` installs the committed pre-push hook automatically. `just verify-ready`, the hook,
and `just push` reject a stale or old-contract receipt. Manual installation remains available:

```console check=false
just setup-hooks
```

Both `just ci` and `just ready` run the base-aware documentation-impact audit used by GitHub.
They compare `HEAD` with its merge base on the branch the change descends from; an isolated
repository falls back to `HEAD^`. A contract-bearing source change must update the document named
by `docs-audit.toml` or carry a narrow, reviewed waiver.

## Which base the gates use

The diff gates measure a change against the branch it descends from, not always against `main`.

- `origin/develop` is the base when the merge-base of `HEAD` and `origin/develop` is not
  already contained in `origin/main`. A later commit on `develop` does not change that. The
  scored revision is that merge-base, so the diff is the feature commits.
- Otherwise the base is `origin/main`.
- When the merge base equals `HEAD` — a push to an integration branch — the base is `HEAD^1`.
- `--base <rev>` overrides all of it.

`crates/cli/src/base_rev.rs` owns that rule, and the diff gate, `just ready`, and the
documentation-impact audit all read it. The rule matters because a branch cut from `develop` does
not contain `main`'s later commits: measured against `main`, every function `develop` already
carries would score as if this change had introduced it.

CRAP and cyclomatic complexity share one diff gate. The gate scores a function only when that
function's line span intersects a line `git diff` added or modified since the merge-base. Untouched
functions are not scored. There is no committed per-function baseline and no waiver.

A new function must meet both limits: CRAP at or under 29.9 (`.cargo-crap.toml` `threshold`) and
cyclomatic complexity at or under 20 (`code-metrics/function-complexity.toml`
`new_function_ceiling`). A function that already exists on the merge-base may stay over a limit.
If it is over a limit after the change, that score must not be strictly greater than the score
measured on the merge-base. CRAP and cyclomatic are compared separately. A CRAP rise counts when
the new score exceeds the base by more than 0.001. A cyclomatic rise counts when the new score
exceeds the base by more than 0.01. Scores at or under the limit pass.

A rename or a move is the same function. The gate pairs it with the merge-base function that no
longer exists at its old identity: first by the same qualified name, then by a normalized body
similarity of at least 0.8. The pair is a touched legacy function, and its cap is the matched
base score. A copy of an over-limit function, while the original still exists, is a new function
and must meet the limits. A split keeps the original identity as legacy. Each extracted function
is new.

`just ci` runs the CRAP diff gate on every host. It measures HEAD with cargo-llvm-cov and
cargo-crap. It measures merge-base coverage only when a touched legacy function is over 29.9.
That report is cached at `.liberado/crap-base-<sha>.json`. GitHub Actions restores the same
report from the `crap-report-<sha>` cache when a push to `main` or `develop` saved it, and
measures on a miss.
The CRAP job inherits `contents: read`. It does not grant `actions: write`. `actions/cache`
uses the runner cache token.

The base lcov file is an absolute path under the HEAD checkout, `.liberado/diff-gate-base.lcov`.
The merge-base worktree does not contain `.liberado`, so a relative `.liberado/crap.lcov` path
cannot be created there. The temporary worktree is `.liberado/diff-gate-worktree`. It is removed
with `git worktree remove --force` and `git worktree prune` when the measurement returns and
when it returns an error.

Before that coverage run, the console and `.liberado/diff-gate-report.json` name each touched
legacy function that is over the CRAP limit. Each line has `file:line`, the function name, and
the current CRAP score. The report field is `base_crap_triggers`.

The base coverage target is `.liberado/diff-gate-cov-target`. It is separate from the HEAD
llvm-cov target. Registry artifacts are hardlinked into it. Workspace binaries, profraw, and
profdata are not copied, so the two coverage reports do not mix. A missing HEAD target leaves
the base target cold. The gate still measures the merge-base.
`just function-complexity` and the early-lint job run the cyclomatic half. They do not run
coverage. Both halves write `.liberado/diff-gate-report.json`.

`just ready` runs the cyclomatic diff gate, then the exact Linux CRAP diff gate.
`just crap-linux` remains available for a focused check. It runs natively on Debian/Linux. On
Windows it maps the checkout into the Debian WSL
distribution, bundles the clean committed `HEAD` into a managed Linux-native workspace, and runs
`liberado ci crap --base <merge-base-sha>` there. The native workspace prevents Windows worktree
metadata and coverage objects from contaminating Linux tests or reports. Driver and coverage
artifacts use separate Linux-only target directories under the selected user's cache.
The default distribution name is `Debian`; set `LIBERADO_DEBIAN_WSL_DISTRO` when the installed
Debian-compatible distribution uses another name. The runner selects the first non-root login so
permission-sensitive tests retain their meaning; set `LIBERADO_DEBIAN_WSL_USER` to choose another
login. Windows checkout paths are changed to forward-slash form before `wslpath` maps the bundle,
so a worktree such as `C:\tmp\review` keeps each path component intact.

On every host, `just ci` compares `code-metrics/unwrap-classification-baseline.json`. Only
Linux `just ci` rewrites it. A Windows rewrite dirties the tree, and `just ready` then cannot
run Debian CRAP, which validates a clean committed `HEAD`. GitHub only reads the baseline. To
record a new best off Linux, run `just unwrap-ratchet` on purpose and inspect the diff before
you commit it. The Linux write uses `cfg!(target_os = "linux")` inside `run_quality_ratchets`.
The CRAP diff gate is not behind that compile-time gate. It runs on every host. `module-health`
remains available as a manual command (`just module-health`) and no longer runs inside `just ci`,
`just ready`, or GitHub Actions.

The unwraps classifier and ratchet are configured in `code-metrics/unwrap-classification.toml` and committed
in `code-metrics/unwrap-classification-baseline.json`. The AST classifier walks production `.unwrap()` and
`.expect()` calls, categorizing them into proven invariants, local failures, and process-fatal unwraps.
New process-fatal unwraps are blocked by CI without a narrow, reviewed waiver.

Unwrap classification is behind the `liberado-cli` feature `ci-unwraps` (tree-sitter + tree-sitter-rust)
so the default product graph stays slim. Operator recipes pass the feature explicitly:

- `just ci` runs `cargo run -p liberado-cli --features ci-unwraps -- ci`
- `just unwrap-classification` runs `… --features ci-unwraps -- ci unwraps`
- `just unwrap-ratchet` runs `… --features ci-unwraps -- ci unwraps-ratchet`

Invoking `liberado ci unwraps` / `unwraps-ratchet` without `--features ci-unwraps` returns an error that
points at those just recipes. See also [slim-build.md](slim-build.md) for the feature fence.

## Live E2E evidence and the WebUI gate

`just e2e` boots a real `liberado serve` child process against a temporary vault, a temporary
`liberado.db`, a local mock OpenAI-compatible provider, and the real stdio MCP binaries. Every
test writes durable evidence under `.liberado/e2e/<run-id>/<test>/`, so a green run and a red
run both leave a record. `LIBERADO_E2E_ARTIFACT_DIR` moves that root; `.liberado/` is
gitignored, so evidence never dirties the readiness receipt.

Each test directory holds `report.json` (schema 1: status, phases with durations, the WebUI
outcome, and the evidence file list), `summary.md` (the same run in one page), and the evidence
itself: the daemon log, the generated `topology.toml` and `policy.toml`, the vault and data
directories as the daemon left them, the recorded mock-LLM traffic, and — when the headless
phase ran — WebUI screenshots plus `smoke-report.json`. A phase that panics is recorded as
`failed` with its name, because the report is written when the test value drops.

The headless WebUI phase needs the release bundle (`dx build -r -p liberado-webui --web`) and
Chrome or Edge. Without them `just e2e` skips it, prints a warning, and records
`webui.status = "skipped"` with the reason. `just e2e-webui` sets
`LIBERADO_E2E_REQUIRE_WEBUI=1`, which turns that skip into a failure. The `webui` job in
GitHub Actions builds the bundle, resolves Chrome, runs the live E2E with that flag, and uploads
the artifact; a missing bundle, a missing browser, or a broken UI fails the job, and
`deploy-image` waits for it.

## Operator recipes

The cross-platform operator recipes call the Rust CLI and read host-specific values from
`ops.toml`. Copy `config.example/ops.toml` to an untracked location, then pass it with
`--config` or `LIBERADO_OPS_CONFIG`. The main entry points are:

- `just ops-config-check --config <path>` — validate operations configuration.
- `just dev-start`, `just dev-status`, and `just stop-daemon` — manage a local daemon.
- `just deploy-homelab`, `just deploy-webui-homelab`, `just smoke-homelab`, and
  `just latency-homelab` — run configured remote operations.
- `just webui-smoke` — headless Chrome smoke against the release WebUI bundle (also runs in CI
  after the WASM build).
- `just paseo-install` — install and register the configured ACP bridge.
- `just branches-clean` — audit merged branches with the standalone Python tool; deletion still
  requires its explicit `--apply` flag.

The justfile is only the convenience surface. Rust owns operator business logic, and the Python
branch cleaner remains independent so repository cleanup never depends on the binary built from
the repository being cleaned.

## Build profiles

Two build profiles share the same lockfile. Day-to-day builds, tests, and per-PR
CI target `default-members` in `Cargo.toml` (excluding the frozen coding pack,
sidecars, and WASM-only WebUI).

- `just build` / `just build-slim` — default product workspace (excludes frozen
  coding pack, sysmap, free-proxy, and WASM-only WebUI).
- `just build-all` — full native workspace including frozen coding pack and
  sidecars (`--workspace --exclude liberado-webui`).
- `just build-release` — release binary of `-p liberado-cli` (the `liberado`
  binary).
- `just build-slim-release` — release variant of the default product workspace.

## Mutation-testing recipes

The `just` file carries the mutation campaign entry points backing
[`skills/mutants-campaign.md`](../../../skills/mutants-campaign.md):

- `just mutants <crate-dir>` — run cargo-mutants for one crate and append a ledger row to
  `code-metrics/mutants-ledger.json` (append-only; a row is recorded only when outcomes are complete and
  viable).
- `just mutants-agent` — coder-agent only (`--lib-only`; its e2e test hangs under mutants).
- `just mutants-record <crate-dir>` — ingest an existing `mutants.out/` without re-running.
- `just mutants-report` / `just mutants-next` — workspace health and the next crate to
  campaign.

These recipes build through `CARGO_TARGET_DIR=target/liberado-invoke` so the invoke binary never
collides with `target/debug`. Per-crate baseline timeouts live in the CLI's
`build_mutants_command`; add an entry there when a crate's unmutated baseline exceeds the 3s
floor on a cold cache.

Coverage, mutation, and comparison jobs stay on isolated targets. Ordinary coding worktrees
may share a managed cache when `[coder.workspace]` names one. See
[`cargo-targets.md`](cargo-targets.md).

## Memory on a 16G host

Workspace Clippy (`cargo clippy --workspace --all-targets`) and `cargo llvm-cov` start several
`rustc` / `clippy-driver` processes. Each often needs several GiB. That is the usual pin on a
16G N150, not the later test run. `just ci` is `cargo run … -- ci`, so those children inherit a
jobserver sized to the CPU count unless Liberado drops it.

`liberado ci` removes the inherited jobserver and sets `CARGO_BUILD_JOBS` from free RAM: it
keeps 4 GiB for the OS, desktop, daemon, and Cargo, and counts one rustc job per 4 GiB after
that. A host with about 6 GiB free therefore gets one job. Set `LIBERADO_CI_JOBS` to force a
count. The console prints `cargo jobs=N (…)` at the start of the run.
