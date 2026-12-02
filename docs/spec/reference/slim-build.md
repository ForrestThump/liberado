---
kind: reference
status: active
authority: normative
domain: build
canonical_for: slim-build
open_items: false
last_verified: 2026-12-01
---

# Slim build profile

The workspace contains every crate Liberado ships, including sidecars the
Liberado product root does not run. `default-members` in the root `Cargo.toml`
names the day-to-day set: `just build` and `just build-slim` compile it, and
`just build-all` compiles the whole workspace.

## Recipes

| Recipe | What it builds |
|---|---|
| `just build` | Default product workspace (`default-members` in `Cargo.toml`). Day-to-day build. |
| `just build-all` | Full native workspace, including the frozen coding pack and the sidecars: `cargo build --locked --workspace --exclude liberado-webui`. |
| `just build-release` | Release binary of `-p liberado-cli` (the `liberado` binary), without the `coding` feature. |
| `just build-slim` | Alias of `just build` (`cargo build --locked`). |
| `just build-slim-release` | Release build of the default product workspace, e.g. for shipping `liberado-conformance`. |

The Dockerfile builds `-p liberado-cli -p liberado-conformance --features coding`.
That is the homelab image: the live daemon still hosts the coding pack. A default
`cargo build -p liberado-cli` does not. The image does not pass `coder-full`.

## Gated packages

These crates stay in the workspace (the full build still compiles them via `just build-all`)
but are fenced out of the default build by `default-members` in the root `Cargo.toml`:

- `liberado-sysmap` — the 2D system-map library.
- `liberado-sysmap-cli` — the `just sysmap` / `just sysmap-json` runner.
- `liberado-sysmap-gui` — the native window.
- `sysmap-core` — graph model shared by the sysmap crates.
- `liberado-provider-free-proxy` — free-proxy provider binary.

The frozen coding pack (`liberado-coder-*`, `liberado-acp-bridge`, `liberado-harness-eval`,
`liberado-heuristics-tuner`) is fenced out of the default build too.

None of these are runtime dependencies of `liberado-cli`, `liberado-server`,
`liberado-daemon`, or `liberado-main-agent`. The `Runtime wiring for the 2D
system map` comments in those crates' `Cargo.toml` files are
`[package.metadata.liberado.flows]` entries for the sysmap tool — not Cargo
dependencies — and must remain.

`liberado-webui` is also excluded. The WebUI is WASM-only; `cargo build` on the
host produces no useful artifact and the workspace Clippy already excludes it.

## Why the crates stay in the workspace

CI must keep building everything. Per-pull-request CI builds the default members only;
the full workspace and the `--features coding` check run on pushes to `main` and on manual
dispatch. Removing the crates from `[workspace].members` would break that contract and every
docs/impact binding. Excluding them from `default-members` keeps CI whole and gives the slim
build a fast path.

## Operator commands

```console
# A: today's default product build (unchanged)
just build
# equivalent cargo:
cargo build --locked

# B: the full native workspace, with the frozen coding pack and the sidecars
just build-all
# equivalent cargo:
cargo build --locked --workspace --exclude liberado-webui

# C: slim build profile (debug) — an alias of `just build`
just build-slim
# equivalent cargo:
cargo build --locked
```

`just build-release` stays the default graph: `-p liberado-cli` with no features.
The homelab image is the exception. Its Dockerfile passes `--features coding`.

## Feature fences on the product graph

Beyond excluding sidecars from `build-slim`, several heavy optional surfaces are
Cargo-feature-fenced off the **default** `liberado-cli` / `liberado-server` graph:

| Feature | Crate | What it pulls |
|---|---|---|
| `coding` | `liberado-cli` (propagates to server, bootstrap, dispatch-pack) | in-process coding pack: coder-agent, coder-core, coder-sandbox, harness-eval. Slim coder-tools (`default-features = false`) |
| `ci-unwraps` | `liberado-cli` | tree-sitter + tree-sitter-rust for `liberado ci unwraps` |
| `coder-full` | `liberado-server` / `liberado-cli` | requires `coding`, then gix + go/python/typescript grammars via coder-tools |
| `vector-local` | `liberado-server` / `liberado-cli` | optional `liberado-memory-store` + `turbovault-vector` (fastembed) for in-process guidance |

`liberado-coder-runner` (`liberado-coder-run`) enables full coder tools by default.
`liberado-memory-mcp` keeps `vector-local` enabled. `just ci` / `just unwrap-classification`
pass `--features ci-unwraps`.

This is a dependency boundary only — not a dispatcher / task-flow redesign.


## Feature-unification caveat

The fences above hold for **package-scoped** product builds:

- `cargo build -p liberado-cli` / `-p liberado-server`
- `just build-release` (builds `-p liberado-cli` with no features)

The homelab image passes `--features coding` and does not pass `coder-full`.
Package-scoped `--features coding` stays on slim coder-tools.

They do **not** hold for a single Cargo resolve that also builds
`liberado-coder-runner` or `liberado-acp-bridge`. Those crates enable
`liberado-coder-tools` `full` / `full-tools`, and Cargo **unions** features
across the workspace resolve — so one shared `coder-tools` artifact can be
built with `git` + `multi-lang` and linked by every dependent in that resolve
(including paths that look like `cli → server → coder-agent`).

Verify the slim product graph with `-p liberado-cli` (or `-p liberado-server`),
not with bare `cargo tree -i gix` / `cargo build --workspace`. Splitting
coder-tools into separate crates to defeat feature unification is out of scope
here.


