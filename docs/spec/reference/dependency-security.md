# dependency-security.md

This path remains because a test or a CI check requires it.

Dependency admission uses cargo-deny (`deny.toml`) and cargo vet (`supply-chain/`).
`liberado-sysmap-gui` disables `eframe`'s `accesskit` default feature so the Linux `zbus 5` / `atspi` stack is omitted from `Cargo.lock` and no `zbus 5` advisory ignores are needed in `deny.toml`.
The parity ledger is in [ROADMAP.md](../../../ROADMAP.md).
Agent rules are in AGENTS.md, GOALS.md, PRINCIPLES.md, and GRIPES.md at the repository root.
