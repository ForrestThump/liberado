# Backlog branch workflow

## When to use

- Picking up a row from `docs/roadmap.md`
- Shipping one row per branch, and opening a pull request into `develop`
- Keeping several in-flight agent branches straight without polluting git history

## Rules (read first)

1. **One row per branch.** Confirm the row is still open (not marked Landed) before you start.
2. **Start from an outcome, then take any unblocked row.** Pick the weakest Level 2 outcome, then a
   row whose named dependency has landed. Rows are not a total order; independent rows run in
   parallel. Skip only an external wait or access blocker, and record it.
3. **Propose what is missing.** A capability with no row is a proposal: name the outcome it
   advances, the evidence that it is absent, and the smallest slice that proves it. Add the row in
   the pull request that implements it.
4. **Declare the integration shape before branching.** Record the base SHA, predecessor, shared
   files, and merge order in `current_unmerged_work.md`.
5. **Change only your own row's status** in `docs/roadmap.md`. Leave every other row alone.
6. **`current_unmerged_work.md` is local only.** It lives at the repo root, is listed in
   `.git/info/exclude`, and is **never committed**. Update it when you finish or abandon a branch.
7. **CI-equivalent gates must pass** on the branch before you call the row done:
   - `cargo fmt --all --check`
   - `cargo test --workspace --no-fail-fast`
   - `cargo clippy --workspace --exclude liberado-webui --all-targets -- -D warnings`
8. **No test theatre.** Tests must drive the real shipped entry point. Break the production path once
   per claimed behaviour, watch a real test fail, restore, and keep the failure output.
9. Prefer **scoped** `cargo mutants` (or manual per-behaviour mutation) over unscoped workspace
   mutants.
10. **Push and open the pull request yourself.** The target is `develop`. Never merge to `main`, and
    never approve your own pull request.

## Flow

### 1. Pick a row

```text
docs/roadmap.md          → vision, outcomes, and the open rows (one row per PR)
```

Check dependencies: do not start a row that needs an unlanded prerequisite.

### 2. Choose the base and branch

Branch from `develop`. Branch from `main` only for a change that must ship before the next
promotion. If the row depends on an unmerged predecessor or changes the same integration points,
branch from that predecessor. Do not stack unrelated work.

```bash
git fetch origin
git checkout develop          # or the predecessor, or main for a release-only change
git pull --ff-only
git checkout -b feat/<short-row-name>
```

The gates measure a change against the branch it descends from, so a branch off `develop` is scored
against `develop`. Put the base SHA, predecessor, shared files, and merge order in the pull-request
body.

### 3. Implement and test

- Keep the change focused on the row's acceptance criteria.
- Add or extend real tests that fail if the shipped path is broken.
- For each changed behaviour: mutate production code → test fails → restore.
- Capture gate logs and mutation evidence under your session scratch dir (not a shared temp path).

### 4. Gates

```bash
cargo fmt --all --check
cargo test --workspace --no-fail-fast
cargo clippy --workspace --exclude liberado-webui --all-targets -- -D warnings
# optional, scoped:
cargo mutants -p <crate> --file <path> ...
```

Fix failures before recording the branch as ready. `just ci` runs the full local gate set, and
`just push` runs `just ready` before it pushes.

### 5. Record in-flight work (local only)

Edit `current_unmerged_work.md` at the repo root:

| Row | Branch | Status |
|---|---|---|
| **N.N** short title | `feat/...` | Base `<sha>`; predecessor `<row-or-none>`; overlaps `<paths-or-none>`; merge after `<row-or-develop>`; PR `<url>` |

Confirm ignore:

```bash
git check-ignore -v current_unmerged_work.md
# must print a hit from .git/info/exclude
```

Do **not** `git add` this file.

### 6. Open the pull request into `develop`

```bash
just push
gh pr create --base develop --title "..." --body-file <body>
```

The body carries the row, the outcome it advances, the mutation evidence, the real-path evidence,
the placement decision, and the integration details. Then wait for the gate:

- green required checks, and
- one formal GitHub pull-request review from a reviewer that is not you.

Any system that posts a real review with a capable model satisfies the review gate. Liberado's own
shepherd or cold-review flow is one option, not a requirement. Address retained findings on the same
branch; do not thrash. After a predecessor merges, rebase dependent branches onto the new base,
rerun all gates, and require fresh CI:

```bash
git checkout feat/<branch>
git rebase develop
git push --force-with-lease
```

When the pull request merges, remove its row from `current_unmerged_work.md` locally.

## Skill commits vs feature work

- Playbooks under `skills/` that change the *process* are ordinary changes: they follow the same
  branch, gate, and review path as code.
- Feature code stays on its own branch and is listed in `current_unmerged_work.md` until merged.
