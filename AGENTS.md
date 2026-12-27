# How an agent works

Liberado is a personal AI operating layer. A daemon runs agent sessions on an Obsidian vault. The surfaces are the TUI, the WebUI, the CLI, and Telegram. Packs add domains. The coding pack is the first pack.

Read these files before you change the product:

- [PRINCIPLES.md](PRINCIPLES.md) — rules you do not change
- [GOALS.md](GOALS.md) — what success looks like
- [ROADMAP.md](ROADMAP.md) — the parity ledger, ordered by priority
- [GRIPES.md](GRIPES.md) — what the owner found in daily use

## Before you start

1. Search for an open pull request on the same row or gripe. Continue that pull request when one is open.
2. Work [GRIPES.md](GRIPES.md) while it has an open line. When it has none, work the open row in [ROADMAP.md](ROADMAP.md) with the lowest approved priority number. Choose one slice. You choose the slice.
3. Verify the slice with tests. Break the behavior, watch the test fail, restore the code, and watch the test pass. Confirm the mutation is in the source before you run the test.
4. Stop and ask the developer before you change [PRINCIPLES.md](PRINCIPLES.md), merge to `main`, or deploy anywhere other than the homelab. A deploy to the homelab does not need a fresh ask.

## What an agent may change

An agent may change the product inside a pull request. A change to [PRINCIPLES.md](PRINCIPLES.md), a merge to `main`, or a deploy anywhere other than the homelab still stops and asks the developer. The merge gate is the control: green required checks and one review from a reviewer who is not the author.

An agent may add a row to the ledger and propose a priority. A human approves the priority. Work only rows with an approved priority.

Research the reference systems only when a human asks for it. Name who asked and when.

## Where work lands

`main` is the released branch. `develop` is the integration branch. Open the pull request against `develop`. Branch from `develop`.

The gates score the change against the branch it descends from. That base is `origin/develop` when the merge-base of `HEAD` and `origin/develop` is not already in `origin/main`. Otherwise the base is `origin/main`.

A merge into `develop` needs green required checks and one formal GitHub review from a reviewer who is not the author. Do not approve your own pull request.

Do not force-push a shared branch. Do not touch production data unless the human says so.

Record live branch dependencies in `current_unmerged_work.md` at the repo root. Do not commit that file.

## Build and test

The toolchain is `rust-toolchain.toml`. Do not name the version in another file.

Cargo fetches the `turbovault` and `turbomcp` forks by git revision. Nested clones are not required. Do not junction those directories into a worktree. `git worktree remove` follows the junction and deletes the original.

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) is the CI authority.

```bash
just build-slim
just ci
just preflight
just ready
just push
cargo test --locked --no-fail-fast
cargo test -p liberado-test-support
```

Run `just push` (or `just ready`) before you push a feature branch. It runs `fmt`, `cargo metadata --locked`, strict `clippy`, and `cargo test` on the crates you changed plus `liberado-test-support`, and writes a receipt bound to `HEAD` and the tree. GitHub Actions runs full Linux CI + CRAP on PRs to `develop`, and enforces Windows + full workspace checks on `main`. Use `just push-main` (or `just ci` — full log in `.liberado/ci.log`) before pushing to `main`.

`cargo test` stops at the first failing test binary. Use `--no-fail-fast` when you need the full failure set.

A rebase, merge, or amend invalidates earlier checks. Run `just ready` again after the final commit. `just push` runs `just ready` and then pushes. The receipt is bound to `HEAD` and the tree. A stale receipt does not count.

Gates compare against the base commit. A failure that already exists on the base is not yours to fix unless that is the task.

`cargo metadata --locked` must succeed. CI can regenerate `Cargo.lock` when the resolve is not locked. Commit the lockfile when you add a dependency.

Tests that run `git commit` must set `user.email` and `user.name`.

Windows CI runs on pushes to `main` and on manual dispatch. It does not run on every pull request. Line endings, short paths, and `cmd` differ there. `GIT_CONFIG_GLOBAL` pointing at a file with `autocrlf=true` reproduces the line-ending case.

## Quality gates

A new function must land at CRAP ≤ 29.9 and cyclomatic complexity ≤ 20. The gate scores a function only when the pull request changes a line in its span. A function that is already over a limit on the merge-base may stay over that limit. Its score must not rise. A rename or a move keeps that cap. A copy, while the original still exists, is new.

Do not edit a baseline by hand. The unwrap baseline is rewritten only on Linux `just ci`. Module health is manual. Run `just module-health-ratchet` on purpose and read the diff.

The coding pack refuses a `succeeded` report while `cargo check` is red. A host failure, including a full disk, ends the run. The model does not get another turn.

Check free disk space before a long run. Sweep leftover `cargo-mutants` copies.

## Layers

Each crate has a role in `[package.metadata.liberado]`. [`crates/test-support/tests/layer_rules.rs`](crates/test-support/tests/layer_rules.rs) enforces the dependency direction. A new crate needs a role. A surface depends only on client crates. A pack does not sit under kernel, config, or store.

The crate list is [`docs/spec/reference/crate-map.md`](docs/spec/reference/crate-map.md). Regenerate it with `just gen-crate-map`. That path stays because CI checks it.

For how a crate works, read `crates/<name>/src/lib.rs` before you search old notes.

A trait that shared test doubles implement must live below every crate that tests against it. A `#[cfg(test)]` build is a second instance of the crate. That is why `ToolRuntime` lives in `liberado-tool-runtime`.

## Tests and state

Do not use process-global environment variables for test state. `cargo test` runs tests in one binary at the same time. Pass the path as an argument. One test may still set the variable to prove the production entry point reads it.

In a mutation loop, copy the file to a scratch directory and restore from that copy. `git checkout` on the file has destroyed uncommitted work.

Run a gate as its own step. Read the output. A chain that pushes in the same command can hide a failure.

## Coding pack

Read the trace before you change the coding pack. The trace is `<workspace>/coder-traces/<session>.json`. It records the tools offered, the text, the calls, and why the turn ended. Traces written before 2026-08-10 can be incomplete. `CoderEvent::SessionAborted` records a crash. A trace that ends without it ended by decision.

These three changes were tried. They did not improve the outcome:

- Adding `grep` changed which tools were called. It did not lower the edit failure rate.
- Adding `todowrite` was adopted. It did not create the gap that a better harness shows.
- A fuzzier edit matcher was not the bottleneck. The reliable harness reads enough to write a correct anchor the first time.

`cargo check` is not a test run. A model that reports success after a compile has not shown that the tests pass.

Do not treat the old drop in edit-failure rate as a controlled comparison. The numbers came from different tasks.

When the same model succeeds in another harness, look for a harness cause.

A config value that parses can still be unread. When you add a field to `CoderTuning`, find every `CoderRunConfig` initializer and confirm the field arrives. Extend [`crates/test-support/tests/config_literal_rules.rs`](crates/test-support/tests/config_literal_rules.rs).

Confirm the config directory was loaded before you blame a setting. An installed binary does not walk up to this repo. Set `LIBERADO_CONFIG_DIR`.

Oversized tool results go under `.liberado/offload`. The model sees a preview and can read the rest.

Interactive ACP `done` runs `[projects.preflight.interactive]`. The project file names the steps. An empty table means there is no `done` tool.

Harness comparisons need the `liberado-harness-worker` binary beside the `liberado` executable, and the policy file `.liberado/harness-worker.json`.

Reinstall `liberado-acp` after you merge a change the bridge links. A dispatched run uses the installed binary. Prove the new binary with a string that only the new build contains.

## Where the machinery lives

- `crates/coder-agent/` — coding-pack session, intake, build, gates
- `crates/coder-tools/` — tools the model calls
- `crates/coder-sandbox/` — workspaces, worktrees, checkpoints, preflight
- `crates/executor/` — the decide and act loop
- `skills/` — task playbooks
- `skills/coder/` — coder prompts compiled into `liberado-coder-core`
- `code-metrics/` — CRAP limits, module-health and unwrap baselines, the mutants ledger
- `liberado shepherd` — moves agent pull requests to ready or blocked

Mutation campaigns follow [`skills/mutants-campaign.md`](skills/mutants-campaign.md). Builds use `target/mutants/`. `just mutants-report` reads `code-metrics/mutants-ledger.json`.

## Documents

The agent documents are the five root files. Do not add a new tree of plans.

A few paths under `docs/` remain because a test or a CI check requires the path. Those files are not the queue. The files on disk are the list.

## Writing

When you write to the user, use Simplified Technical English. Also follow Zinsser's four principles: simplicity, brevity, clarity, and humanity.
