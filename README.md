# Liberado

Rust-native, self-hosted AI agent orchestrator and life integration system. One daemon serves several people, reasons with a model, and acts through tools under capability limits. Surfaces (TUI, WebUI, CLI, Telegram, Matrix, phone) are clients. They do not own the loop.

## Start here

| For… | Go to… |
|------|--------|
| How an agent works | [AGENTS.md](AGENTS.md) |
| What success looks like | [GOALS.md](GOALS.md) |
| Rules that stay in force | [PRINCIPLES.md](PRINCIPLES.md) |
| The work queue | [ROADMAP.md](ROADMAP.md) |
| What the owner found in use | [GRIPES.md](GRIPES.md) |
| Crate inventory | [docs/spec/reference/crate-map.md](docs/spec/reference/crate-map.md) |

`liberado.db` is the database and the source of truth. The daemon is the only writer. Obsidian and the other surfaces are views.

## Development

- Day-to-day build: `just build-slim` (full workspace: `just build`)
- Workspace: Cargo crates under [`crates/`](crates/)
- Layer rules: `crates/test-support/tests/layer_rules.rs`
- Example config: [`config.example/`](config.example/)
- Agent playbooks: [`skills/`](skills/)
- Quality-metric baselines: [`code-metrics/`](code-metrics/)

## License

See [LICENSE](LICENSE).
