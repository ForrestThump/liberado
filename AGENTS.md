# Working in this repo

Liberado is a personal AI operating layer: a daemon that runs agent sessions against an Obsidian
vault, with chat surfaces (TUI, WebUI, CLI, Telegram, Matrix) and domain **packs** (coding first).

This file is the orientation an agent needs before touching anything. It is deliberately short —
everything else is a pointer, because 150+ docs read in full is worse than none. Run `just ci` to
validate, then `just push` to write the receipt and push. A green local run is how you keep GitHub
from sending the work back.

## Build and test

**Cargo fetches the co-developed forks by git rev.** `turbovault*` and `turbomcp*` crates are
pinned to the ForrestThump forks, one commit SHA per fork. The turbovault pin is the pull request
#7 merge (task-parser filter nesting and time handling) on top of the pull request #6 jiff merge;
the turbomcp pin is the merge of turbomcp pull request #6 (`fix/stdio-cancel-safe-read`) into the
fork's `develop`, which moves the MCP line transports' input into a reader task so a handler
response cannot cancel a half-read JSON-RPC message. Nested `turbovault/` and `turbomcp/` clones
inside this repo are not required; leftover directories stay gitignored if present.

`.github/workflows/ci.yml` is the authority on what CI runs, and preflight mirrors it.

```bash
just build-slim                               # day-to-day build (default members)
just ci                                        # full local CI + CRAP diff gate; run before you push
# Caps rustc jobs from free RAM (override LIBERADO_CI_JOBS). Workspace Clippy is the memory hog.
just preflight                                 # fmt / clippy / test / deny, no llvm-cov
just ready                                     # final gate + exact Linux CRAP + HEAD/tree receipt
just crap-linux                                # exact Debian CRAP; uses Debian WSL on Windows
just push                                      # `just ready`, verify the receipt, then push
just push-main                                 # `just ci`, `just ready`, verify the receipt, then push
# a green `just ci` is a few lines. Failures are extracted. Full log: .liberado/ci.log
cargo test --locked --no-fail-fast            # day-to-day test run (default members)
cargo test --workspace --no-fail-fast          # full workspace; --no-fail-fast matters; see below
cargo clippy --workspace --exclude liberado-webui --all-targets -- -D warnings
cargo fmt --all --check
cargo test -p liberado-test-support             # the layer-rules gate
```

Toolchain is pinned in `rust-toolchain.toml` (1.94.1). Don't name a version anywhere else.

## Architecture in one paragraph

Crates are tagged with a **layer role** in `[package.metadata.liberado] role` and the dependency
direction between layers is **mechanically enforced** by `crates/test-support/tests/layer_rules.rs`.
A new crate with no role fails that test. Surfaces may depend only on `client` crates; packs never
sit beneath kernel/config/store. If a dependency feels awkward, the layering is usually telling you
something rather than being in the way.

- **What each crate is:** [`docs/spec/reference/crate-map.md`](docs/spec/reference/crate-map.md) —
  generated from the manifests; regenerate with `just gen-crate-map`.
- **Why the layers are what they are:** [`docs/spec/architecture/contracts.md`](docs/spec/architecture/contracts.md).
- **What is being worked on:** [`docs/roadmap.md`](docs/roadmap.md) — the product vision, the
  outcomes that measure it, and the only implementation queue. Any row whose dependency is met is
  open; propose a row when a capability is missing.

## Branches and merging

`main` is the released branch. `develop` is the integration branch, and agent pull requests target
it. Branch from `develop` unless the change must ship before the next promotion.

- The gates measure a change against the branch it descends from: `origin/develop` when the
  merge-base of `HEAD` and `origin/develop` is not already contained in `origin/main`, otherwise
  `origin/main`. A later commit on `develop` does not change that, and the scored revision is that
  merge-base.
- A push to `develop` runs the full matrix and publishes a `liberado:develop` image, so the branch
  can be deployed and exercised as a whole.
- **Merge gate for `develop`:** green required checks plus one formal GitHub pull-request review
  from a reviewer that is not the author. Any system that posts a real review with a capable model
  satisfies it; Liberado's own shepherd is one option, not a requirement. Never approve your own
  pull request.
- Promoting `develop` into `main` is the owner's decision. Do not merge to `main`.
- Never force-push a shared branch, and never touch production data without explicit authorization.

## Which docs are true

`docs/` is large and not uniformly current. Before relying on a plan, check its `**Status**:` header
— most carry one, and it is usually accurate.

| Path | What it is |
|---|---|
| `docs/spec/` | Contracts and reference. Closest to truth; changes with the code. |
| `docs/roadmap.md` | Product direction and open work, in one file. **Start here.** |
| `docs/future-work/` | Plans and findings. **Read the status header.** Some are shipped and kept only for the rules or review record they carry. |
| `docs/future-work/*/archive/` | Finished or abandoned. **Not current truth.** |
| `docs/validation/` | Mutation-testing records. Historical evidence, not instructions. |

Keep current priorities and branch state out of this file. They change faster than durable agent
rules and become false guidance after a merge. Use `docs/roadmap.md` for the next item
and the local `current_unmerged_work.md` (repo root, never committed) for live branch dependencies.

The module-level `//!` docs are unusually thorough here and explain *why*, not just what. For "how
does X work", read `crates/<x>/src/lib.rs` before searching `docs/` — it is more likely to be right,
because it cannot drift from the code as easily.

## Conventions that will trip you

**Run the mutation your test claims to catch.** Break the fix, watch the test fail, restore it. A
test that passes both ways reports coverage it does not have. This has caught fake tests in review
more than once, including ones written with care.

**And confirm the mutation applied.** A search-and-replace whose needle does not match leaves the
code intact, the suite green, and looks exactly like an escaped mutation. Assert on the substitution
(`assert old in source`) before running the tests. This has happened twice. Restore from a copy in a
scratch directory — **never `git checkout <file>` in a mutation loop**, which has twice destroyed
uncommitted work.

**`cargo test` stops at the first failing test binary.** Use `--no-fail-fast` whenever you need the
complete failure set — comparing a branch against its base is meaningless with a truncated list.

**Run `just ci` before you push — CRAP and cyclomatic complexity are a diff gate.** The gate
scores a function only when its line span intersects a line the pull request changed. Untouched
functions are not scored. There is no committed per-function baseline and no waiver. A new
function must land at CRAP ≤ 29.9 and cyclomatic ≤ 20. A function that already exists on the
merge-base may stay over a limit, and that score must not rise above the score measured on the
merge-base. A rename or a move keeps that cap. A copy, while the original still exists, is new.
`just ci` runs the CRAP half on every host. It measures merge-base coverage only when a touched
legacy function is over 29.9, and it caches that report at `.liberado/crap-base-<sha>.json`.
`just ready` still runs the exact Linux CRAP diff gate, natively or through Debian WSL. Split
the function or add tests. Do not edit a baseline by hand. A green `just ci` is a few lines; the
full child log is always `.liberado/ci.log`.

**The unwrap baseline writes only on Linux `just ci`.** Nothing in GitHub Actions reads or writes
`code-metrics/unwrap-classification-baseline.json`. Windows `just ci` compares it and does not
rewrite, so the working tree stays clean for `just ready`. To record a new best off Linux, run
`just unwrap-ratchet` and inspect the diff. **Module health is manual-only**: it is not in `just ci`,
`just ready`, or GitHub Actions, so nothing rewrites `code-metrics/module-health-baseline.json` on
its own. Run `just module-health-ratchet` on purpose and inspect the diff.

**A rebase invalidates every earlier check.** A merge, rebase, conflict resolution, amend, or base
update changes the artifact under review. Run `just ci`, then `just push`, after the final commit.
`just push` runs `just ready` and pushes; readiness includes exact Linux CRAP, natively on Debian
and through Debian under WSL on Windows. The commands write gitignored receipts bound to HEAD and
the complete tracked and untracked tree. `just ready` installs the committed pre-push verifier
automatically, and `just push` refuses missing or stale evidence. Do not treat validation from
before a rebase as evidence.

**Gates compare against the base commit, not against green.** Preflight
(`crates/coder-sandbox/src/preflight.rs`) fails only on failures *absent from the base*, so a red
base does not trap a correct change. Pre-existing failures are not yours to fix unless that is the
task.

**Tests that shell out to git must set an identity.** `user.email`/`user.name` exist on every dev
machine and on no CI runner, so `git commit` in a temp repo passes locally and fails in CI.

**Windows is a CI target and differs in ways that pass locally.** The `test-windows` job runs on
pushes to `main` and on manual dispatch, not on every pull request. Line endings
(`core.autocrlf` is on by default there), 8.3 short paths (`RUNNER~1` vs the canonical name), and
`cmd` vs `sh` still bite. Reproduce the runner's condition rather than trusting a green local run —
`GIT_CONFIG_GLOBAL=<file with autocrlf=true>` is often enough.

**Never junction leftover `turbovault/` or `turbomcp/` directories into a git worktree.** Those
names stay gitignored in case a local clone is present, but they are not required to build: Cargo
fetches the ForrestThump forks at their pinned commit SHAs. Creating a scratch worktree and
linking leftover clones in with `mklink /J` works — until `git worktree remove --force` follows
the junction and deletes the **contents of the originals**. Copying leftover dirs, or omitting
them, both avoid it. Confirm the git+rev pins with `cargo metadata --locked`.

**A trait that shared test doubles implement must live below every crate that tests against it.**
A crate's `#[cfg(test)]` binary is a *second* rustc instance of that crate, so a double from
`liberado-test-support` compiled against the normal instance implements a *different* trait than
the unit test sees — the "multiple different versions of crate X in the dependency graph" error,
which looks like a version skew and is not one. Dev-dependency cycles resolve in Cargo but still
hit this wall. This is why `ToolRuntime`/`RuntimeFactory`/`RebindableRuntime` live in
`liberado-tool-runtime` (foundation), not in executor/mcp.

**A green suite does not prove the lockfile was committed.** CI resolves without `--locked` and
regenerates `Cargo.lock` in place, so adding a dependency and forgetting the lock passes every check
and lands a `main` that fails `--locked` builds. `cargo metadata --locked` is the check that catches
it, and it takes a second.

**Process-global state in tests wants removing, not locking.** `LIBERADO_DATA_DIR` and friends are
read by production code; `cargo test` runs a crate's tests concurrently in one binary, so unguarded
`set_var` / `remove_var` produces flakes that always pass when re-run alone. A lock is the obvious
fix and it is not enough: clippy's `await_holding_lock` forces the guard to drop before the first
`await`, so it covers the *set* and not the clearing, and the window it leaves is real. That window
cost a Windows-only CI failure in `coder-sandbox::checkpoint` — a test cleared `GIT_CONFIG_GLOBAL`
and deleted the file it named, and a concurrent `git init` in an unrelated test died with `fatal:
unknown error occurred while reading the configuration files`. (Git tolerates that variable naming
a file that does not exist; it fails that way when it cannot *access* the path, which on Windows
includes a file mid-deletion.) Prefer an argument the caller
supplies (see `ShadowGit::open_or_init_at`), leaving one test on the env var to pin that the
production entry point still reads it.

## Where the agent-facing machinery lives

- `crates/coder-agent/` — the coding pack (session lifecycle, intake, build, gates, fan-out).
- `crates/coder-tools/` — the tools the model actually calls.
- `crates/coder-sandbox/` — workspaces, worktrees, checkpoints, preflight.
- `crates/executor/` — the bounded decide/act loop shared by all agents.
- `skills/` — task playbooks (e.g. `cold-review-pr.md`, `mutants-campaign.md`).
- `skills/coder/` — compile-time + runtime coder prompts (`include_str!` in `liberado-coder-core`).
- `code-metrics/` — CRAP and complexity limit configs, module-health and unwrap baselines, mutants ledger.
  (Root `.cargo-crap.toml` remains for cargo-crap discovery; keep it identical to `code-metrics/cargo-crap.toml`.)
- `liberado shepherd` — drives agent PRs to ready-or-blocked on the same differential rule.
- `crates/harness-eval/` and `liberado coder compare prepare|run|save|submit|await` — own durable Liberado/Pi comparisons: pinned
  worktrees, separate Cargo caches, 30-minute compile ceilings, spawn-on-submit dispatch behind a
  spool-wide runner lock (one paid run at a time), saved Git refs, and stable logs/traces under
  one run directory. Dispatch needs two pieces of untracked runtime state: the
  `liberado-harness-worker` binary as a sibling of the `liberado` executable, and the executor
  policy at `.liberado/harness-worker.json`. See
  `docs/spec/reference/harness-comparisons.md`.

**A `succeeded` report is not accepted while `cargo check` is red.** The coding pack refuses it
in the same executor conversation (`WorkspaceCompileGate`, PR #163). Partial, Failed, wrap-up
and turn exhaustion keep the dirty tree. The post-execute ship bar still runs `cargo test`.

Interactive ACP `done` is the converse analog: it runs `[projects.preflight.interactive]`
through the same `run_preflight` runner. Do not hard-code a compile command in the feature;
the project file names the steps. No table means no `done` tool.

**A host failure ends the run.** Disk-full and the same infrastructure class are not a repair
the model can make. The finish gate refuses `succeeded`, the executor files `Failed`, and the
model does not get another turn (PR #166).

**Oversized tool results are offloaded, not discarded.** Command output over the cap, and any
oversized tool result when the executor has a spill directory, is written under
`.liberado/offload`. The model sees a head+tail preview and can `read_file` the rest (PR #167).
Backend gates and the ship bar still truncate.

**Debugging an agent run: read its trace, do not re-derive it.** Every coding run writes
`<workspace>/coder-traces/<session>.json` recording, per turn, the tools the model was *offered*
(guards withdraw them mid-run, so this changes), its text verbatim, what it called, and why the turn
ended. Four consecutive failures were once each diagnosed by reading Rust and guessing, while the
model's own explanation of the problem sat unrecorded. `[coder] trace_formats` can additionally emit
`openai-messages` — the flat message shape Kilo Code and OpenHands persist — for comparing a run
against another harness on the same task.

The file is `{ session_id, request, events: [...] }` — one flat list, each event tagged by `type`.
The ones worth reading: `model_request_sent` (tools offered *and the system prompt*, once per
distinct hash), `model_turn_finished`, `tool_started` / `tool_finished`, `loop_guard_triggered`,
`critic_verdict`. Reads-per-successful-edit is a dozen lines of Python over `tool_finished` and is
the metric that has tracked real progress.

Traces written **before 2026-08-10 are incomplete** — until PR #124, an attempt that ended on an
unhandled error discarded its whole event log, so one run put 122 tool calls on the wire and 76 in
its traces. Counts from older traces are lower bounds. `CoderEvent::SessionAborted` is the event
that now records a crash and its reason; a trace ending without it ended by decision, not by
accident. The measurement history and its caveats are in
[`docs/future-work/coder-harness-reliability-2026-08.md`](docs/future-work/coder-harness-reliability-2026-08.md),
**including three reasonable hypotheses that were tried and did not work.** Read it before
proposing a fix to the coding pack.

**Check that the config file was loaded at all before blaming a setting.** `liberado-acp` read
`LIBERADO_CONFIG_DIR` directly instead of calling `liberado_config::config_dir()`, so it opted out
of the other three resolution tiers. At the time, nothing set the variable — not Paseo's provider
entry, not `scripts/dispatch-acp-run.js` — so every dogfood run since Paseo landed read **no**
`topology.toml`, `policy.toml`, or `tuning.toml`: no declared project (hence no ship bar), and an
empty capability grant. Both now set it (`crates/ops/src/paseo.rs` and
`scripts/dispatch-acp-run.js`), but the lesson stands: the bridge logs the resolved directory and
which of the three files exist at startup, so read that line before concluding a setting does not
work. Note the installed binary lives in `~/.cargo/bin`, so the walk-up-from-the-binary tier finds
no repo `config/` — an explicit `LIBERADO_CONFIG_DIR` is the only reliable answer for an installed
bridge.

**A config value that parses is not a config value that is read.** Ten settings have shipped green
while a consumer hardcoded a literal instead of reading them — `[coder.gate]`, `[coder.coder]`,
`[coder.progress]`, `trace_dir`, the coder role model, two in `coder-runner/src/main.rs`, the
critic model, and `[coder.workspace]`, which was a documented TOML key serde did not have. Symptom:
changing the setting does nothing, silently. When you add a field to `CoderTuning`, grep every
`CoderRunConfig {` initializer and make sure yours arrives.
`crates/test-support/tests/config_literal_rules.rs` is the mechanical guard — extend it rather than
relying on care.

**Disk exhaustion is a real failure mode here, not a hypothetical.** A coding run died at 0.1 GB
free. `target/` reached 71.6 GB in one checkout, and `cargo-mutants` copies the whole workspace into
`%TEMP%` per run and leaves it there when killed (~23 GB in leaked clones). Check free space before
a long dispatch and sweep `%TEMP%\cargo-mutants-*`. The harness now reports this honestly instead of
telling the model to fix it (PR #119), but it cannot prevent it. For mutation campaigns, read
`skills/mutants-campaign.md`: builds use `target/mutants/`, and `just mutants-report` reads
`code-metrics/mutants-ledger.json` for survivor counts and commit drift.

**Reinstall `liberado-acp` after merging anything the bridge links.** A dispatched run tests the
installed binary, not your working tree. A run once silently tested a stale build; it was caught
only by an error string in the trace that no longer existed in the source. Verify with a string
only the new build contains.

When responding to the user, write in ASD-STE100, or Simplified Technical English

And also follow Zinsser's four principles of quality writing:

1. Simplicity
2. Brevity
3. Clarity
4. Humanity
