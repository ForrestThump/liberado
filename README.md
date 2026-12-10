# Liberado

Rust-native **personal AI system** and **agentic orchestration** substrate: one daemon watches a vault, reasons with an LLM, and acts through MCP tools under capability/zone containment — without reacting to its own writes (provenance loop-break). Surfaces (TUI, WebUI, CLI, Telegram, Matrix) are clients; they do not own the loop.

## Documentation hub

**All product docs live under [`docs/`](docs/README.md).** Start there.

| For… | Go to… |
|------|--------|
| First run | [docs/impl/getting-started/quickstart.md](docs/impl/getting-started/quickstart.md) |
| How it works | [docs/spec/architecture/overview.md](docs/spec/architecture/overview.md) |
| Sessions model | [docs/spec/architecture/sessions.md](docs/spec/architecture/sessions.md) |
| Frozen seams | [docs/spec/architecture/contracts.md](docs/spec/architecture/contracts.md) |
| Product direction and what to build next | [docs/roadmap.md](docs/roadmap.md) |
| HTTP/SSE API | [docs/spec/reference/api.md](docs/spec/reference/api.md) |
| Crate inventory | [docs/spec/reference/crate-map.md](docs/spec/reference/crate-map.md) |
| Failure-modes checklist | [docs/spec/architecture/failure-modes.md](docs/spec/architecture/failure-modes.md) |

## Strategy (short)

Personal assistant first. Liberado owns the data, the rules, and reliable delivery: tasks, reminders, budget, and recovery. The life MCP (`/api/life/*` and `/mcp/life`) is in place; the focus row is the SQLite task record on the existing `liberado.db`. Obsidian presents tasks and keeps the journal and notes. Agent pull requests land on `develop`; `main` is the released branch. The [roadmap](docs/roadmap.md) holds the product vision, the outcomes, and the open rows.

Direction is in that same file. The July 2026 competitive note is historical: [docs/spec/architecture/positioning.md](docs/spec/architecture/positioning.md).

## Development

- Day-to-day build: `just build-slim` (full workspace: `just build`)
- Workspace: Cargo crates under [`crates/`](crates/)
- Contributor and agent orientation: [AGENTS.md](AGENTS.md)
- Layer rules (mechanical): `crates/test-support/tests/layer_rules.rs`
- Example config: [`config.example/`](config.example/)
- Agent playbooks + coder prompts: [`skills/`](skills/) (coder prompts under `skills/coder/`)
- Quality-metric baselines: [`code-metrics/`](code-metrics/)

Nested MCP checkouts (`liberado-*-mcp/`, `turbovault/`, …) may appear for co-dev; they are **not** the Liberado workspace product docs.

## License

See [LICENSE](LICENSE).

**Last updated:** 2026-12-10 — the focus row is the SQLite task record, and any other row whose dependency is met is open. The vision, the outcomes, and the work queue are [docs/roadmap.md](docs/roadmap.md).
