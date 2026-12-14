# Backlog branch workflow

## When to use

- Choosing a slice from [GRIPES.md](../GRIPES.md) or [ROADMAP.md](../ROADMAP.md)
- Opening a pull request into `develop`

Follow [AGENTS.md](../AGENTS.md), [GOALS.md](../GOALS.md), [PRINCIPLES.md](../PRINCIPLES.md), [ROADMAP.md](../ROADMAP.md), and [GRIPES.md](../GRIPES.md).

## Rules

1. Search for an open pull request on the same row or gripe. Continue that pull request when one is open.
2. Choose one slice of one open row or gripe. You choose the slice.
3. Verify the slice with tests. Break the behavior, confirm the mutation is in the source, watch the test fail, and restore it.
4. Stop and ask Forrest before you change [PRINCIPLES.md](../PRINCIPLES.md), deploy, or merge to `main`.
5. Record the base SHA, predecessor, shared files, and merge order in `current_unmerged_work.md`. That file is local. Do not commit it.
6. Target `develop`. Do not approve your own pull request.

## Flow

Branch from `develop`.

```bash
git fetch origin
git checkout develop
git pull --ff-only
git checkout -b feat/<short-slice-name>
```

Run the tests that cover the slice, then:

```bash
cargo fmt --all --check
cargo test --locked --no-fail-fast
cargo clippy --workspace --exclude liberado-webui --all-targets -- -D warnings
```

`just ci` is the full local gate. `just push` runs `just ready` and then pushes.

Open the pull request against `develop`. The body names the row or gripe, the test evidence, and the base SHA.

A merge into `develop` needs green required checks and one formal GitHub review from a reviewer who is not the author.
