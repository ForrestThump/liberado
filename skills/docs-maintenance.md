# Documentation maintenance

The agent documents are the five root files:

- [AGENTS.md](../AGENTS.md) — how an agent works
- [GOALS.md](../GOALS.md) — what success looks like
- [PRINCIPLES.md](../PRINCIPLES.md) — rules that stay in force
- [ROADMAP.md](../ROADMAP.md) — the parity ledger
- [GRIPES.md](../GRIPES.md) — what the owner found in daily use

Do not add a new document tree. Fold a rule an agent must obey into one of those five files.

A path under `docs/` remains only when a test or a CI check requires it. The files on disk are the list. Do not treat those files as the queue.

When you touch a kept path, run:

```bash
just check-links
just docs-audit
just docs-meta-check
just check-crate-map
```

Code, tests, and schema are the source for behavior. The five root files are the source for agent rules.
