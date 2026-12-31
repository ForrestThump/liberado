# local-readiness.md

This path remains because a test or a CI check requires it.

The final local gate is just ready.
It runs formatting, locked metadata, strict Clippy, and tests on changed native packages plus `liberado-test-support`.
The function score uses a diff gate in GitHub Actions CI, and `just push-main` runs full local CI plus `just crap-linux` before pushing to `main`.
End-user QA scenarios run via `just e2e-ux` (`--mock` for offline runs).
Optional faster local test runs use `just nextest` and `just nextest-p <name>` when `cargo-nextest` is installed.
The parity ledger is in [ROADMAP.md](../../../ROADMAP.md).
Agent rules are in AGENTS.md, GOALS.md, PRINCIPLES.md, and GRIPES.md at the repository root.
