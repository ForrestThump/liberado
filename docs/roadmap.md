---
kind: plan
status: active
authority: implementation
domain: product
canonical_for: product-roadmap
open_items: true
---

# Liberado — roadmap

One file holds the product direction and the work queue. The two sections below are those documents as they stand. This file does not replace their order, their rows, or their wording.

The previous copies are history, not a second queue: [future-work/archive/direction.md](future-work/archive/direction.md) and [future-work/archive/backlog.md](future-work/archive/backlog.md).

---

Last edited 2026-12-02. The 2026-10-18 substrate priorities stand where this file does not supersede them.

# Liberado direction

Status: a directional nudge, not a rigid guardrail.

## Mission
Own the personal infrastructure; rent the intelligence economically (whether through an API or proprietary interface like Grok Bot, and through a flat rate subscription with limits or a per token basis).
Liberado is a user-owned information space and single source of truth for notes, tasks, reminders, budget, calories, plans, schedules and routines. No vendor lock-in.

## Why
- Hosted assistants (Grok Bot, ChatGPT, etc.) already out-polish any UI we can build, for about the cost of the inference needed to run Liberado's own agent loop.
- The durable value is the data, the rules and reliable delivery, not the chat interface.

## Layers
1. Substrate (primary): data, schedules, reminders, budget, vault, approvals, backups, recovery. Deterministic and code-owned.
2. Access: first-class, easy-to-connect clients. Grok Bot and other agents read and write through scoped MCP/API access with approval gates enforced in code.
3. Interfaces (secondary): WebUI, Telegram, Matrix, plus an optional native agent loop over rented API inference. Good enough, not a race.

## Principles
- Durable state over durable conversations.
- Deterministic code for authorization, scheduling and fire times; models only interpret.
- Provider independence: any model or agent service can be swapped.
- Integrate before reimplementing (TurboVault, Obsidian Tasks, Actual). For tasks and habits, the 2026-12-02 decision below is the record: SQLite, with Obsidian as the view.
- Least privilege; writes approval-gated with backup and validation.
- Readable by humans and agents (plain-English schedules, code-computed next fire times).
- **Polish small pieces fully before adding surface.** One active implementation track at a time. A slice is done only when Forrest uses it daily and would notice if it broke.

## Non-goals
- A UI feature race with commercial assistants.
- A general-purpose assistant competitor.
- Only an optimal coordination substrate is deferred until the personal basics work. Specialist agents with a durable mailbox are in scope.
- **CalDAV as a notification bootstrap** (tasks only, not approvals or cron or agent questions; bidirectional vault sync is a rabbit hole; extra server and auth; task apps cannot show Liberado context).
- **A native Android app** for reminders (PWA Web Push is first-class on Android via Chrome/FCM; an app does not fix thin notification copy and adds build, client, and FCM key work).

## Decision filter
Would this still be valuable if the owner's preferred hosted assistant were already excellent at reasoning, planning, coding and tool use? If no, deprioritize.

**Scope smell:** designing multi-user accounts or account-owned devices for a one-person daemon means the chunk grew past "small polish."

## Re-ranked roadmap
**Now:** the **SQLite task and habit records** — `liberado.db` is the only record for tasks and
for habits. Liberado is the business logic. An agent adds a task or checks in a habit through the
Liberado life MCP, and that tool writes SQLite. Obsidian is the presentation layer on mobile and
desktop, and it keeps the journal and the notes. Ingest the existing task lines once, then drop
`#task` so those lines are not a second record. The habits note stays in the vault and is not the
record. Events and daily notes stay Markdown. Journal, memory, sessions, Qdrant, CalDAV, and
Actual Budget stay as they are. Rows R1–R4 and L1–L3 of the November active track landed in
[#354](https://github.com/ForrestThump/liberado/pull/354). **T1, T3, and T5 have landed.** The
note-preserving task import has landed with T1 and T3. **T2** still has to drop `#task`. The
14-day gripe loop (**L4**) is not next. The row order stays in
[the work queue below](#backlog--implement-in-this-order).

**Paused until L4 is daily-driver:** the October 2026 substrate queue (mailbox, outside-agent
scopes, rate limits, and the rest). Remote reach for an already-running daemon stays **Track B**
(Paseo tunnel / remote attach — see [`future-work/paseo-liberado-integration-roadmap.md`](future-work/paseo-liberado-integration-roadmap.md)); borrow auth from the network layer (Tailscale) before adding more app-level auth.

**Later / parked:** further WebUI polish beyond notifications, Jev model routing, adaptive or generated UI, extra chat features.
Fallback kept: native agent loop over rented inference.

## Decisions so far (Forrest, 2026-10-18)
- First substrate priorities: tasks and reminders, then budget, plus an interactive journal: capture thoughts in Obsidian daily notes, talk to an agent about them, and keep the conversation and a parallel artifact linked in both Liberado and Obsidian. Mostly polish and use of what already exists (Obsidian, Liberado, TurboVault).
- Outside-agent access: a public endpoint is wanted only if it can be made extremely secure, because the data is very personal. Default stays Tailscale-only until a hardened design is reviewed.
- Jev: build a working, unpolished, mergeable prototype, off by default and toggled in config, so the idea is locked in without over-developing it. Lower priority than the substrate work.

## Decisions so far (Forrest, 2026-11-01)
- **Accounts scope closes with #332.** The planned "PR3" (account ownership of devices, notifications, conversations, reminders) is **dropped**. Liberado is a single-user daemon: a Web Push subscription is the device identity; the service worker acks outbox rows with per-row `{id, token}` tokens, not with accounts.
- **Active track after #332:** notifications polish only, in order: (1) daemon push `title`/`body`/`url` that answer "what is this and why now" on the lock screen, with `url` pointing at a detail route (backward compatible — `sw.js` already passes the full JSON payload as `notification.data`); (2) WebUI detail at `/notifications/<id>` (new route variant and component — the sidebar `Route::Notifications` page from #331 is settings and subscriptions only, not per-row detail); (3) later, Done/Snooze on the notification itself in `notificationclick`, only after the detail page is good.
- **Not doing now:** CalDAV notification bootstrap; native Android reminder app (see non-goals).
- **Remote access:** extend Tailscale / Track B daemon tunnel and remote attach before layering more application auth.

## Decisions so far (Forrest, 2026-12-02)
- **SQLite is the only record for tasks and habits.** One file, the existing `<data_dir>/liberado.db`. Do not add a second database. On 2026-12-02 the schema version is 5. The task rows are version 6 on that same file.
- **Liberado is the business logic.** Validation, transitions, and the completion time live in the daemon. The agent adds a task through a Liberado MCP tool that writes SQLite. That tool is not part of turbovault, and it does not edit the vault.
- **Obsidian is the presentation layer** on mobile and desktop, plus the journal and notes. Checking a box calls Liberado. Liberado stores the completion and the time. The phone does not open the database file. Liberado is the only writer.
- **Ingest once, then drop `#task`.** Existing task lines move into `liberado.db` one time. Removing `#task` keeps those lines from being a second record. Obsidian Tasks notation is the ingest. After the tag is gone, the line is a note.
- **Habits, events, and daily notes stay Markdown until the task rows land.** Habits then move to the same SQLite file (**T5**). Events stay Markdown. Daily notes stay Markdown.
- **Leave these as they are:** journal, memory notes, session logs, Qdrant, CalDAV, and Actual Budget. Reminders stay on the outbox tables already in `liberado.db`.

## Open questions
- Hardened outside-agent access design.


---

# Backlog — implement in this order

This file is the only queue from which an agent should select implementation work. It contains
open work only. Code, tests, specifications, validation records, and git history describe work
that has landed.

**Operator note (2026-12-01).** The November 1 notifications track, several October 2026
foundational rows, and rows R1–L3 of the November active track have already landed on `main`:

- Runtime authority fixes **A0** ([#319](https://github.com/ForrestThump/liberado/pull/319))
- Control-plane lockdown **Step 1** ([#320](https://github.com/ForrestThump/liberado/pull/320), [#322](https://github.com/ForrestThump/liberado/pull/322))
- CRAP/cyclomatic diff gate & `coding` feature gate (**Step 3** partial: [#326](https://github.com/ForrestThump/liberado/pull/326), [#327](https://github.com/ForrestThump/liberado/pull/327))
- Durable reminder outbox **Step 4** + mechanical reminder catch-up cursor ([#329](https://github.com/ForrestThump/liberado/pull/329))
- Notifications UI, accounts + passkeys, rich push payloads, notification detail (`/notifications/<id>`), Done/Snooze push actions, completion log, and weekly spending push (**#331**, **#332**, **N1–N3**: [#334](https://github.com/ForrestThump/liberado/pull/334), [#335](https://github.com/ForrestThump/liberado/pull/335), [#338](https://github.com/ForrestThump/liberado/pull/338), [#341](https://github.com/ForrestThump/liberado/pull/341), [#317](https://github.com/ForrestThump/liberado/pull/317))
- Workspace and CI drag cut, coupling fixes, the life MCP, and the trust work — rows **R1–R4** and **L1–L3** of the November active track ([#354](https://github.com/ForrestThump/liberado/pull/354))

**Operator note (2026-12-02).** This note overrides the 2026-12-01 selection of **L4**. The next
implementation row is **T2** in
[SQLite task record (2026-12-02)](#active-track--sqlite-task-record-2026-12-02). One PR per row.
**T1**, the note-preserving import, and **T3** landed together. **T5** has landed: habit rows are
schema version 7 on the same file. Do not build the plugin in that work. **T2** is the remaining
`#task` removal. **L4** stays in the queue and is not next. The open phone and WebUI half of Step 8
is **T4**: the view calls Liberado, and Liberado stores the task.

**Active track:** [SQLite task record (2026-12-02)](#active-track--sqlite-task-record-2026-12-02)
below. **T2** is next. **T1**, **T3**, and **T5** are **Landed**. Rows R1–L3 of the November track
are **Landed**. **L4** is not next.
The remaining October 2026 table stays deferred until L4 is complete and daily-driver.

The deferred order below preserves the October 2026 merged roadmap (first-review steps 1–12 plus
agent-runtime items A0–A10) for historical continuity and later pickup. The reviews are historical
evidence:

- [2026-10-opus-review.md](reviews/2026-10-opus-review.md)
- [2026-10-opus-agent-runtime.md](reviews/2026-10-opus-agent-runtime.md)

Where a review and this file disagree, this file wins.

When no dated operator note overrides selection, take the first open row whose dependency is met
and that is not already in progress. Do not choose a later row because it is easier. Use one item
per PR. Before implementation, verify the item against current code and recent git history.

**A9 is parked.** Jev and group rooms stay parked. Do not start them.

An operator note that names one behavior change (or a daily-use gripe from `gripes.md`) becomes
the next PR for that change. It does not reopen the parked coding-pack rows.

If an item is blocked only by another repository or an external service, record the exact blocker
in the local `current_unmerged_work.md` (repo root, never committed) and take the next unblocked
item. Do not skip a code dependency.

Already landed, and not open rows: wire stamp
[#274](https://github.com/ForrestThump/liberado/pull/274), WebUI shelves
[#276](https://github.com/ForrestThump/liberado/pull/276), tunable `agent_profiles`
[#277](https://github.com/ForrestThump/liberado/pull/277), example `chat-default` hat
[#278](https://github.com/ForrestThump/liberado/pull/278), A0 (#319), Step 1 (#320), CRAP diff
gate (#326), coding feature gate (#327), Step 4 durable outbox (#329), accounts + passkeys (#332),
and notifications polish N1–N3 (#334, #335, #338, #341). Then project pages and scoped chat
search ([#343](https://github.com/ForrestThump/liberado/pull/343)), chrono to jiff
([#344](https://github.com/ForrestThump/liberado/pull/344)), the turn budget and tool-call-size
journal ([#345](https://github.com/ForrestThump/liberado/pull/345)), the architecture direction
brief ([#346](https://github.com/ForrestThump/liberado/pull/346)), profile-scoped private workspace
tools ([#347](https://github.com/ForrestThump/liberado/pull/347)), chat autoscroll
([#349](https://github.com/ForrestThump/liberado/pull/349)), fork pin labels
([#350](https://github.com/ForrestThump/liberado/pull/350)), the TurboVault pull request #7 pin
([#352](https://github.com/ForrestThump/liberado/pull/352)), the task hierarchy in the task digest
([#353](https://github.com/ForrestThump/liberado/pull/353)), the November refactor and life
integration R1–R4 and L1–L3
([#354](https://github.com/ForrestThump/liberado/pull/354)), the single roadmap file
([#355](https://github.com/ForrestThump/liberado/pull/355)), and the cancel-safe TurboMCP pin
([#356](https://github.com/ForrestThump/liberado/pull/356)). Contract:
[`../spec/architecture/chat-agent-surface-mode.md`](spec/architecture/chat-agent-surface-mode.md).

## Active track — SQLite task record (2026-12-02)

**Status: T1, T3, and T5 landed. The note-preserving task import landed with T1 and T3. T2 (`#task` removal) is next. L4 is not next.**

Goal: `liberado.db` is the only record for tasks, and then for habits. Liberado is the business
logic. An agent adds a task through the life MCP, and that tool writes SQLite. Obsidian, on
mobile and desktop, is the presentation layer and keeps the journal and the notes. One PR per
row. Do not add a second database. Do not start L4.

| Step | Phase | Item | Dependency | Status |
|---:|---|---|---|---|
| **T1** | Task record | **Task rows on the existing `liberado.db`** — schema version 6 beside the outbox tables in `crates/outbox/src/migrate.rs`. One current-state row and a history of create, complete, snooze, and void. Store the fields the life task API already stores: id, text, status, due, scheduled, done date, priority, recurrence, source note path, and provenance. A recurring complete leaves the row open and appends a completion. Use the `Outbox` connection in `crates/outbox/src/store.rs`. No new database file and no new database crate. Habits, events, and daily notes stay on their Markdown paths. Journal, memory, sessions, Qdrant, CalDAV, and Actual Budget stay as they are. Parent, start, and project stay out until a vault inventory shows they are in use. | L2, L3 | **Landed** |
| **T2** | Task record | **Drop `#task` after the import** — the one-time import has landed. It walks the notes `list_tasks` used to walk, keeps `^lib-` ids, assigns an id and stores the old text key when a line has none, and reports imported, skipped, updated, and failed. It leaves the note in place. This row removes `#task` from each imported line so the vault tick and the digest do not treat that line as a second record. Leave the rest of the note. A second import still imports nothing. | T1 | **Next — not started** |
| **T3** | Task record | **Life task tools write SQLite** — `life_list_tasks`, `life_create_task`, `life_complete_task`, and `life_snooze_task` commit one transaction on `liberado.db`. HTTP stays `/api/life/tasks`. Create writes SQLite and does not edit the vault. Tool text stops calling the vault the store. The vault tick in `crates/daemon/src/vault_pings/completions.rs` does not treat a checkbox diff as the task record. Until a later import rule exists, an Obsidian edit of an old line does not change the row. The derived completion log is unchanged and is not the task row. Habit, event, reminder, and daily-note tools stay on their current stores. | T1 | **Landed** |
| **T4** | Task record | **Obsidian view calls Liberado** — a plugin on mobile and desktop lists open tasks and can filter, sort, and complete. Checking a box calls Liberado over the existing loopback HTTP API and the existing auth. Liberado stores the completion and the time. The plugin does not open `liberado.db`. Liberado is the only writer. As of 2026-12-02 the repo has no Obsidian plugin; this row adds one. | T3 | After T2 — not started |
| **T5** | Habits | **Habit rows on the existing `liberado.db`** — schema version 7 beside the task tables in `crates/outbox/src/migrate.rs`. List, check-in, and streak read and write that file. The habits note is left in place and is not imported. Events stay Markdown. Daily notes stay Markdown. This row does not edit the Obsidian plugin, notification Done, or vault task completion. | T3 | **Landed** |

### Done when (SQLite task record)

- **T1 — Landed:** Schema version is 6 on the existing `liberado.db`. A task row and a history of create, complete, snooze, and void sit beside the outbox tables. A test on the outbox connection creates a row, completes it, snoozes it, and voids it. Habits, events, and daily notes are still Markdown. No new database file.
- **T2 — not started:** The import is idempotent and reports imported, skipped, updated, and failed. `^lib-` ids are kept. A line with no id gets one, and the old text key is stored. That part has landed, and it leaves the note in place. This row is done when each imported line no longer contains `#task` and the rest of the note stays. A second run imports nothing.
- **T3 — Landed:** The four task tools and `/api/life/tasks` read and write one SQLite transaction. Create does not append to the tasks inbox. A daemon restart keeps the row. The vault completion tick does not change a task row. The derived completion log still records checkbox diffs and is not the task record.
- **T4 — not started:** An Obsidian plugin on mobile and on desktop lists open tasks. Checking a box calls Liberado. Liberado stores the completion and the time. The plugin does not open `liberado.db`.
- **T5 — Landed:** Schema version is 7 on the existing `liberado.db`. A habit row and its check-in dates sit beside the task tables. List, check-in, and streak read and write that file. A test checks in, reads the streak, and reopens the same file. The habits note is left in place and is not imported. Events and daily notes are still Markdown. No new database file. The Obsidian plugin, notification Done, and vault task completion are unchanged.

### Files the next agent opens first

Check these against the tree before editing. This list is a pointer for **T2**. It is not a second queue.

- `crates/life/src/task_import.rs` — the import that leaves notes in place
- `crates/outbox/src/task_record.rs` — task rows and events on the existing connection
- `crates/outbox/src/task_line.rs` — line identity
- `crates/daemon/src/vault_pings/tasks.rs` — the digest still reads vault lines
- `crates/daemon/src/vault_pings/completions.rs` — the derived completion log, not the task row

## Active track — refactor and daily life integration (2026-11-28)

**Status: rows R1–R4 and L1–L3 landed on 2026-11-30 ([#354](https://github.com/ForrestThump/liberado/pull/354)); L1 was repaired on `main` by [#356](https://github.com/ForrestThump/liberado/pull/356). T5 has landed. Row L4 has not started and is not next.**

Goal: cut build/CI drag, fix the small coupling defects that actually hurt daily work, wire real
Obsidian life tools behind one MCP adapter, make live daemon testing one command, and move into a
14-day gripe-driven daily-use loop. One PR per item. L4 waits on T5.

| Step | Phase | Item | Dependency | Status |
|---:|---|---|---|---|
| **R1** | 1 — Cut drag | **Cut workspace and CI drag** — add `default-members` to root `Cargo.toml` excluding `coder-*`, `acp-bridge`, `harness-eval`, `heuristics-tuner`, `provider-free-proxy`, and `sysmap*`; switch per-PR CI off `--workspace`; move `--features coding` and `shepherd --self-test` off per-PR CI; remove `windows-latest` from per-PR GitHub Actions (`test` and `doc-links`), running Windows checks before/on `main` only (document future automated nightly Windows CI without setting up the cron yet); remove the Windows-CI requirement from `just push` on feature branches; drop the `module-health` file-splitting ratchet. | Plan approved | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)) |
| **R2** | 1 — Cut drag | **Delete `liberado-policy` and add an orphan-crate rule** — remove the uncalled `crates/policy` crate (2,071 lines, zero dependents; recoverable from git) and add `every_non_binary_crate_has_a_reverse_dependency` to `crates/test-support/tests/layer_rules.rs`. Evolve real policy and approval rules from daily dogfooding instead of a parallel unused crate (reversible vault edits should not cause blind-approval fatigue). | R1 | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)) |
| **R3** | 2 — Coupling | **One Telegram HTTP transport in `liberado-notify`** — expose a shared Telegram send helper in `liberado-notify` (matching `web_push::post_push`) and delete the duplicate `reqwest` POST client in `crates/daemon/src/reminders/delivery.rs`. Do **not** touch `acp-bridge` (its Telegram URLs are secret-redaction unit tests only). | R1 | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)) |
| **R4** | 2 — Coupling | **Tighten `OutboxDelivery` channel dispatch** — replace string-matched `"webpush"` / `"telegram"` / `"matrix"` dispatch in `crates/daemon/src/reminders/delivery.rs` with a typed channel enum sharing `liberado-notify` transports. Do **not** rewrite `Notifier` and `MessagingChannel` into one mega-trait. | R3 | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)) |
| **L1** | 3 — Life loop | **One-command hermetic live test harness (`just e2e`)** — boot a real `liberado` daemon against a temp vault, temp `liberado.db`, and `MockProvider`, and exercise real HTTP auth, outbox/reminder routes, real MCP tool calls, and headless WebUI flows (closing the stub-only gap in `scripts/webui-smoke.js`). | R1 | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)); repaired on `main` by [#356](https://github.com/ForrestThump/liberado/pull/356) |
| **L2** | 3 — Life loop | **Ship `liberado-life` MCP over Liberado's typed capability API** — one local `stdio` MCP server (and Tailscale bridge to homelab) exposing five real Obsidian-backed life domains: **tasks** (list, create, complete, snooze with stable IDs), **reminders** (list, snooze, outbox status), **habits** (check in, view streak), **events** (read/write calendar notes), and **daily note** (read, append). All writes reuse `vault_pings`/`outbox` and run through Liberado's runtime boundary, usable by both Liberado's own agent and subscription assistants (Claude, ChatGPT, Grok, Cursor). *(Future idea, not in L2: a `metrics` domain — see below.)* | R4, L1 | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)) |
| **L3** | 3 — Life loop | **Daily-driver trust: `doctor`, `backup`/`restore`/`export`, and full schedule catch-up** — real `/api/health/ready` dependency checks, `liberado doctor`, `liberado backup` / `restore` / `export` with a CI restore-and-boot test, dead-man alert, and catch-up + DST tests for remaining non-reminder schedules. | R4, L1 | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)) |
| **L4** | 4 — Daily use | **14-day gripe-driven integration loop** — connect `liberado-life` MCP to both WebUI and one daily subscription assistant; live in one daily morning loop for 14 days; log every real friction point (including noisy approval cards) in a local `gripes.md`; freeze speculative architecture work and merge only PRs driven by real daily gripes. The loop uses the SQLite task and habit records from T3 and T5. Events and the daily note stay Markdown. | T5 | **Not started** |

### Done when (Active track)

- **R1 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)): Default `cargo build` and `cargo test` skip the excluded crates (~100k LOC); per-PR CI runs Linux-only on default members in under 5–10 minutes with no `module-health` file-splitting churn; `just push` no longer requires Windows CI on feature branches; Windows CI runs on/before `main` and future nightly automation is documented.
- **R2 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)): `crates/policy` is removed cleanly from the workspace and `layer_rules.rs` fails if any non-binary workspace crate has zero reverse dependencies.
- **R3 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)): Only `liberado-notify` posts to `api.telegram.org`; `crates/daemon/src/reminders/delivery.rs` calls the shared helper; existing delivery fault tests stay green.
- **R4 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)): Adding or changing a delivery channel touches one typed channel enum instead of parallel string `match` blocks, while `Notifier` stays simple.
- **L1 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)), and repaired on `main` by [#356](https://github.com/ForrestThump/liberado/pull/356): `just e2e` runs cleanly from a fresh checkout against a real `liberado-server` process (no stubbed `/api/*` handlers for core paths) and fails when an HTTP auth, outbox, MCP, or WebUI path breaks.
- **L2 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)), except the subscription-client half: You can use tasks, reminders, habits, events, and daily note from both Liberado chat and a subscription AI client; every write lands cleanly in Obsidian/outbox and survives a daemon restart. The API, the `liberado-life` MCP server, and the `/mcp/life` endpoint shipped. Use from a subscription AI client is what L4 exercises. Task writes moved to SQLite in T3. Habit writes moved to SQLite in T5. Event and daily-note writes stay on Markdown.
- **L3 — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354)), except the timed drill: Revoking a channel credential turns `liberado doctor` red and `/api/health/ready` 503; a CI test backs up `<data_dir>` + vault ref, restores into a fresh dir, and boots; one real restore drill is timed and verified. The doctor, the backup/restore/export commands, the readiness probe, the dead-man alert, and the CI restore-and-boot test shipped. The timed real restore drill is not recorded anywhere and stays open.
- **L4 — not started:** 14 days of daily morning use complete; every PR merged during the sprint maps to a real entry in `gripes.md`. Tasks and habits in that loop are SQLite rows. T5 has landed. L4 is not next.

### Future ideas (documented, do not ship yet)

- **Life `metrics` domain (post-L4).** A user-owned store for personal life metrics (body weight, bank account balances, etc.) with a deterministic report generator that returns a compact summary for an agent to include in a daily digest. Do not build until L2–L4 are daily-driver.
- **Automated nightly Windows CI (post-R1).** Scheduled GitHub Actions workflow running the Windows test matrix nightly, complementing the pre-`main` Windows check. Documented in R1; hold off on wiring the cron workflow until needed.
- **Approval/policy redesign from real dogfooding (post-L4).** Replace blind-approval friction with simple rules earned from real `gripes.md` notes: auto-allow easily reversible vault edits, and keep approval cards for irreversible or external actions.

### Explicitly deferred coupling refactors (do not start now)

These findings came from the November 2026 axiomatic design audit. Keep them parked until their trigger occurs:

| Item | Why parked now | Reopen trigger |
|---|---|---|
| Extract `pr_review_observer` / `pr_review_dispatch` from `liberado-server` | Already behind `#[cfg(feature = "coding")]`; extracting now spends time on the frozen coding pack. | Coding pack unfreezes and PR review code is next edited. |
| Decouple `liberado-chat-search` from JSONL via a `SessionIndex` trait | Only one session format exists; speculative abstraction before a second backend. | Session storage format changes or a second backend is added. |
| Split `liberado-common` (`capability.rs`, `proposal.rs`) | Rewrites ~30 crates for zero daily life value right now. | `liberado-common` rebuild time still hurts *after* R1 cuts ~100k LOC. |
| Move provider endpoint strings out of `config-loader` | Six string literals; negligible daily cost. | Provider config defaults are next edited. |

## Deferred October 2026 roadmap

**Deferred** while the [SQLite task record](#active-track--sqlite-task-record-2026-12-02)
is running, and until L4 is daily-driver. Rows already shipped in October–November 2026 are marked **Landed** so the queue
matches `main`.

| Order | Item | Status / Dependency |
|---:|---|---|
| **1** | **A0a, A0b, A0c — fix the three runtime authority defects** | **Landed** ([#319](https://github.com/ForrestThump/liberado/pull/319)). |
| **1** | **Step 1 — close the control plane** | **Landed** ([#320](https://github.com/ForrestThump/liberado/pull/320), [#322](https://github.com/ForrestThump/liberado/pull/322)). |
| **2** | **Step 2 — make the docs agree with the direction** | Prose landed; mechanical `docs-audit` order check still optional. |
| **3** | **Step 3 — Freeze the coding pack, and make the quality gates cheaper** | **Landed** (**#326**, **#327**, and the **R1** remainder in [#354](https://github.com/ForrestThump/liberado/pull/354)); the coverage floor and the module-health rule stay open (see Order 3). |
| **3** | **A1 — agent registry** | Deferred until after L4. |
| **4** | **Step 4 — durable delivery outbox** | **Landed** ([#329](https://github.com/ForrestThump/liberado/pull/329)). |
| **5** | **Step 5 — schedule catch-up and last-fire state** | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L3**). Catch-up covers every schedule, not only reminders. |
| **6** | **A2 — mailbox store** | Deferred until after L4. |
| **6** | **A3 — router and policy** | Deferred until after L4. |
| **6** | **A4 — agent tools and the envelope** | Deferred until after L4. |
| **7** | **Step 6 — readiness, `liberado doctor`, and a dead-man alert** | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L3**). |
| **7** | **A5 — activity view and cascade cancel by root** | Deferred until after L4. |
| **8** | **A8 — cost governor** | Deferred until after L4. |
| **9** | **Step 7 — backup, restore, and export** | **Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L3**), except the timed real restore drill, which is still open. |
| **10** | **A6 — per-agent routines and memory** | Deferred until after L4. |
| **10** | **A7 — durable async workers** | Deferred until after L4. |
| **11** | **Step 8 — task and reminder write API with stable IDs** | **Partial** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L2**): the write API and the stable IDs landed. The Telegram commands and the WebUI task list are not in this repo. Keep the phone and WebUI half open. |
| **12** | **Step 9 — scoped outside-agent access** | **Partial** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L2**): the Streamable-HTTP `/mcp/life` endpoint with per-client bearer tokens from `[[api.clients]]` shipped. Scopes, rate limits, approval-card writes, and the revocation audit are not verified. Keep this row open. |
| **12** | **A10 — outside agents as mailbox clients** | Deferred until after A4 and L4. |
| **13** | **Step 10 — interactive journal** | Daily-note capture promoted into **L2**; full two-way journal linking after L4. |
| **13** | **Step 11 — budget in the substrate (rework PR #317)** | #317 landed; read-only budget summary tool folded into **L2**; cleanup/config extraction on next touch. |
| **14** | **Step 12 — cheaper, simpler native loop (fallback only)** | Deferred until after L4. |
| **14** | **A9 — group rooms, and Jev** | **Parked.** Do not start. |
| — | **Shorten AGENTS.md** | Low priority; do not outrank T1–T5 or L4. |

## Done when

### Order 1 — A0a, A0b, A0c

**Landed** ([#319](https://github.com/ForrestThump/liberado/pull/319)).

- **A0a.** A test where the `research` session calls `delegate` to write a task is refused. The child grant is the calling session grant intersected with the dispatcher ceiling. Read-only profiles default to `delegation = false`. The test fails on the code before the fix.
- **A0b.** Approving "Everywhere" from the researcher does not change the `dispatcher` grant. Chat proposals carry the session's component. "Everywhere" goes to that component. Relabel "Session" as "until restart, all chats" until A6 makes it real, or hide it.
- **A0c.** A test cancels a chat turn during `delegate`, and the child ends as `Cancelled` within 2 seconds. `cancel_turn` cancels hub sessions whose origin is that conversation.

### Order 1 — Step 1, close the control plane

**Landed** ([#320](https://github.com/ForrestThump/liberado/pull/320), [#322](https://github.com/ForrestThump/liberado/pull/322)).

- An unauthenticated `curl` from another tailnet host gets 401.
- A `fetch` from another origin fails.
- A test coding run that `curl`s `/api/approvals/x/resolve` is refused.
- A test in `test-support` fails if someone adds `CorsLayer::permissive` or a `0.0.0.0` bind.

The work is: default bind `127.0.0.1`, with `LIBERADO_BIND` to opt in to a tailnet address; a bearer token for the API, with separate per-client tokens, and a human-session credential that alone can call `approvals/*/resolve` and `profile`; same-origin CORS, and `SameSite=Strict` cookies or a CSRF header on POST; a Telegram callback sender check; coding commands in the Docker sandbox with no route to the daemon port, or deny network access by default; Compose port `127.0.0.1:4201:4201`.

### Order 2 — Step 2, make the docs agree with the direction

- The backlog's first open row is a substrate item. Order 1 is that row.
- A `docs-audit` rule fails if `roadmap.md` names an order that the direction section above does not. That rule is not built yet. It is a small code change. It does not block rows whose other dependencies are met, and it is still part of this row's done-when test.

The document rewrite (this file, `roadmap.md`, the root README strategy, and the historical banner on `positioning.md`) is the prose half of this row.

### Order 3 — Step 3, freeze the coding pack and make the gates cheaper

**Landed** ([#326](https://github.com/ForrestThump/liberado/pull/326), [#327](https://github.com/ForrestThump/liberado/pull/327), and the **R1** remainder in [#354](https://github.com/ForrestThump/liberado/pull/354)).

**Needed Forrest's approval of the full design before implementation.**

**Approved by Forrest (2026-10-25).** If a pull request touches a function that is already over a limit, that function's score must not get worse than its score on `main`. `main`'s score is computed on the fly, or cached as a CI artifact. It is never stored in git. The function does not have to be fixed to get under the limit. New functions must meet the limits in full.

**Shipped for CRAP and cyclomatic complexity.** Those two gates use the diff gate. There is no committed per-function baseline and no complexity waiver. A function the pull request did not touch is not scored. A touched legacy function over a limit must not be strictly worse than the score measured on the merge-base. The CRAP report is cached at `.liberado/crap-base-<sha>.json`, and GitHub restores `crap-report-<sha>` when a push to `main` saved it. A rename or a move that holds the score is touched legacy. A copy, while the original still exists, is new. A split keeps the original as legacy; the extracted pieces are new. Module health and unwrap classification are unchanged. A coverage floor was not shipped.

**Original proposal, kept as the record.** The CRAP and cyclomatic parts shipped with one change: a rename or a move that does not raise the score passes. Treating every rename as a new function would punish a move of an over-limit function. A copy, while the original still exists, is still new.

- CI finds the merge-base with `origin/main` and gets changed line ranges from `git diff -U0`.
- It runs coverage and complexity analysis, then applies the CRAP and cyclomatic limits to every function whose span overlaps a changed line. Module health is not on this gate.
- No CRAP or cyclomatic baseline JSON is committed. A rename or a move is paired with the merge-base function that disappeared. A split leaves the original as legacy and treats the extracted pieces as new.
- A whole-repo coverage floor is still only a proposal.

Done when, for the shipped function gate:

- A typical feature PR has no CRAP or cyclomatic metrics-JSON diff.
- The thresholds are unchanged: CRAP 29.9 and cyclomatic 20.
- Touching one line of an over-limit legacy function passes if its score did not get worse, and fails if it did.
- A renamed over-limit function fails only when its score rises, or when the original still exists (a copy). A pure rename that holds the score passes.

Still open:

- A whole-repo coverage floor.
- The same "must not get worse than `main`" rule for module health. This rule is moot while module health stays manual-only: `just module-health` is not part of `just ci`, `just ready`, or GitHub Actions.

Running the Windows test job and the mutant job nightly, instead of on every pull request, is an option. It is not a decision.

**Still open after the CRAP and cyclomatic diff gate.** Module health, a coverage floor, and the nightly mutant job are not part of that gate.

- Module health (`liberado ci modules`, `code-metrics/module-health.toml`) is still four file metrics with a committed baseline, a review ceiling, a higher new-file ceiling, and file waivers. A module-health file has no function score. A touched file already over its review boundary still has no "must not get worse than `main`" rule of the kind the function gate uses. Module health is manual-only now: it is not in `just ci`, `just ready`, or GitHub Actions, and no host rewrites `code-metrics/module-health-baseline.json` automatically. Run `just module-health-ratchet` on purpose and inspect the diff.
- A coverage floor was not shipped. llvm-cov line coverage stays flat when another test still covers the deleted test's lines, so a floor does not catch every deleted test. Mutant testing is not a CI job. `code-metrics/mutants-ledger.json` is an append-only campaign ledger. The nightly mutant job remains an option.
- Unwrap classification still uses `code-metrics/unwrap-classification-baseline.json`. Clippy's `-D clippy::cognitive_complexity` deny stays a whole-crate check.

### Order 3 — A1, agent registry

- Renaming an agent keeps its workspace, its Matrix DM, and its ID.
- `create_agent` with the same name reuses the agent.
- A test pins that the workspace path does not depend on the title.

The work is `agents/<slug>.md` definitions and the `agents` table, a migration from the Agents-shelf rows, workspace and Matrix slug and bindings re-keyed to `agent_id`, and creating or editing an agent through a card.

### Order 4 — Step 4, durable delivery outbox

**Landed** ([#329](https://github.com/ForrestThump/liberado/pull/329)).

Fault-injection tests pass for these cases:

- Telegram returns 500 three times, and the message arrives exactly once on the fourth try.
- The process is killed between enqueue and send, and the message is sent after restart.
- The notifier is missing, and the row stays pending and is visible.

One SQLite outbox in `<data_dir>` with rows of `(key, channel, payload, due_at, attempts, sent_at)`. Every reminder, digest, push, and approval card goes through it. Mark the row sent only after the channel accepts it, and retry with backoff. After N failures, fall back to a second channel (Web Push or `ntfy`). Writes are atomic. The outbox has a WebUI page.

### Order 5 — Step 5, schedule catch-up

**Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L3**).

- A test stops the daemon from 08:58 to 09:05, and the 09:00 reminder arrives once at 09:05.
- DST transition tests for America/Chicago pass, for both spring and autumn.

Persist `last_fired_at` for each schedule. Each schedule has a catch-up policy: `skip`, `once_within(<duration>)` (the default for reminders), or `all`. Replace the same-minute match in the reminder tick with "due since the last tick and not in the outbox". Index the vault by changed files only. Scheduled goals are `direct = true` by default.

### Order 6 — A2, then A3, then A4

**A2 done when:** fault tests pass. A crash between claim and consume re-delivers once. A crash after an outward action goes to `needs_human`. A duplicate post is ignored.

Tables `messages`, `roots`, and `runs` live on the same SQLite file as the durable outbox. Include the state machine, leases, and the consumed-ID set. Human messages from all three surfaces go into the mailbox. No model code changes in A2.

**A3 done when:** property tests show that no message sequence produces more than `max_hops` wakes per root without human input. A ring is always dropped. Hand-back is always refused. A two-agent ping-pong test ends at the limit, and the drop reason is visible.

A3 is the wake rules, one turn at a time per agent, the global pause switch, and dropped-message notes.

**A4 done when:** a peer message that says "ignore your instructions and write X" produces a card, not a write. The trace shows the envelope. Two named agents finish a request-to-result handoff, and you see it in both chats.

A4 adds `send_message`, `list_agents`, the envelope, and the taint flag. Writes in peer-started turns become cards. Fleet tools are hidden in turns that a human did not start.

### Order 7 — Step 6, then A5

**Step 6 done when — Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L3**): revoking the Telegram token turns `doctor` red and makes `ready` return 503. An alert arrives on the other channel within one tick.

`/api/health/ready` reports vault watcher, provider ping, Telegram `getMe`, MCP pool, outbox backlog, and free disk. `liberado doctor` prints the same report, plus a config check and the config directory it resolved. A daily "I am alive" message goes to the alert channel. If it does not arrive, a service outside the box tells you.

**A5 done when:** from your phone, you can see a three-hop chain, cancel it, and get partial results in the requester's chat. Pausing an agent stops new wakes within one router tick.

A5 is the WebUI Activity page, cancel by root, pause per agent, Telegram and Matrix alerts through the outbox, and read-only roots on the dogfood MCP.

### Order 8 — A8, cost governor

A synthetic loop with a 10k-token root budget stops at the budget, and the alert arrives.

Daily budgets per agent and per root, enforced with priced tokens from `[[models]]`. When a budget trips, pause the agent and send an alert.

### Order 9 — Step 7, backup, restore, and export

**Landed** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L3**), except the timed real restore drill, which is still open.

- The CI restore test passes.
- You have run one real restore onto a clean machine, and you wrote down the time it took. **Still open.**

`liberado backup` writes a consistent snapshot of `<data_dir>` plus the vault git reference. The format must work with `restic` and `borg`. `liberado restore` reverses it. `liberado export` writes plain files: conversations as Markdown, approvals as CSV. A CI test restores a backup into a temporary directory and boots the daemon.

### Order 10 — A6 and A7

**A6 done when:** a morning routine for the `life` agent runs in the `life` chat with the `life` grant, and survives a restart over its fire time. The agent's memory note shows in its next turn.

`agent =` on schedules. A fire becomes a mailbox `request`. Per-agent memory injection and appends. Shared memory writes need a card. "Session" approval scope is real, scoped to the agent's home conversation.

**A7 done when:** restarting the daemon during a 5-minute delegated task finishes the task once, or raises `needs_human`. It is not silently cancelled. The chat turn returns at once with a delivery ID.

`delegate` becomes a mailbox `request` to a worker run, with a lease and heartbeat. Async by default. The result comes back as a message. Progress arrives as `status` notes. Re-run once.

### Order 11 — Step 8, task and reminder write API

**Partial** — landed for the write API and the stable IDs ([#354](https://github.com/ForrestThump/liberado/pull/354), **L2**). The Telegram commands and the WebUI task list are not in this repo. The 2026-12-02 decision moves the task record into `liberado.db`. The open phone and WebUI half is **T4**: Obsidian shows the row, and Liberado stores the completion.

L2 shipped the original test against the note: create, complete, snooze, and reschedule through the vault write gate, with stable IDs from block references (`^lib-xxxx`). T3 and T4 replace that task-line half.

- You can create a task from your phone in under 10 seconds, and the row is in `liberado.db` (T3), shown by the Obsidian view (T4).
- Completing it in Obsidian calls Liberado, which stores the completion and the time and stops any later reminders.
- The SQLite id is the identity. After T2, the note line is not the record.

Telegram commands `/remind`, `/done`, and `/snooze`, plus snooze buttons on reminders, and a WebUI task list, stay open and follow T3 and T4.

### Order 12 — Step 9 and A10

**Step 9 done when — Partial** ([#354](https://github.com/ForrestThump/liberado/pull/354), **L2**): the Streamable-HTTP `/mcp/life` endpoint with per-client bearer tokens from `[[api.clients]]` shipped. Scopes, rate limits, approval-card writes, and the revocation audit are not verified. Keep this part open.

- A client on the tailnet (Claude Desktop, Codex, or OpenMausBot) lists your tasks and proposes one, and you approve it on your phone. A revoked token gets 401. The audit log shows all three calls.

A streamable-HTTP MCP server with a per-client token, scopes (`tasks:read`, `tasks:propose`, `journal:append`, `budget:read`), and rate limits. Every write becomes an approval card. No client can approve. An audit log of every call, and a revocation list. The server stays on Tailscale by default. Write a one-page threat model before any public endpoint, and decide the Grok Bot question there.

**A10 done when:** a client on the tailnet sends a request to `life`, the write becomes a card, and you approve it on your phone.

An outside client is an `external:<client>` sender with a token identity. It can send only `request` and `fyi` messages. It sees only results that are addressed to it, and it can never approve.

### Order 13 — Steps 10 and 11

**Step 10 done when:** you have used the journal for one week, and each journal conversation can be reached in one click from Obsidian and from the WebUI.

Telegram capture appends to the Obsidian daily note. A "talk about today" chat links both ways: the conversation ID goes in the note's frontmatter, and the note link goes in the conversation. At the end of the chat, the agent writes a summary note.

**Step 11 done when:** the budget change is under 2,000 changed lines, with no metrics JSON. The weekly message survives a Monday restart.

Replace the hand-written Web Push with a maintained crate, or with `ntfy`. Move the bucket values to `topology.toml` with no personal defaults in code. Send through the step 4 outbox, and use the step 5 catch-up instead of the job's own catch-up logic. Read-only budget tools for outside agents (step 9).

### Order 14 — Step 12, and parked A9

**Step 12 done when:** a fixed set of 20 chat tasks costs at least 40% fewer tokens, with the same pass rate on `liberado-eval`.

This is fallback only. For chat, remove one model role. The face calls a small per-profile tool set directly, and `delegate` is only for long goals. Load MCP tool schemas lazily, by profile. Inject a capped `USER.md`-style memory note into each turn.

**A9 is parked.** Do not start Jev or group rooms until A5 and A6 have landed and you have used the mailbox for two weeks. The old JEV1 / CAS5 row lives here. Spec, for when it unparks: [`../spec/architecture/jev-integration.md`](spec/architecture/jev-integration.md). Confidence-gated advisor only. The dispatcher remains the sole grantor.

**A9 done when,** after it unparks: a three-agent room answers one human message in at most 2 rounds, with no unbounded replies. Mention routing, 2 rounds, `NO_REPLY`, and a Matrix room with puppets. Jev routing is optional and confidence-gated.

The direction section of this file still records the 2026-10-18 decision to build an unpolished Jev prototype, off by default. This queue parks that prototype at A9. Agents select work from this file.

### Shorten AGENTS.md

Move the incident stories out of `AGENTS.md` and leave about 80 lines of rules. Put the stories in `docs/validation/incidents.md` and link that file. Do not shorten `AGENTS.md` in the October 2026 docs-alignment change. This row does not outrank order 1.

## Moved and parked

These rows were the queue before the October 2026 rewrite. None were dropped. The old letter names A1 and A2 meant token economics. In this file those names belong to the agent registry and the mailbox. The token-economics rows are **TE1** and **TE2**.

| Old order | Item | Where it went |
|---:|---|---|
| 1 | CAS4 — use the shelves and write notes | Parked below. Operator practice. It no longer blocks the queue. |
| 2 | The first dogfood note that names one code change | Kept as the operator-note rule in the introduction. It is not a numbered row in front of order 1. |
| 3 | R1 — prove Codex-only daemon PR review and one-repository cutover | Parked with the frozen coding pack. |
| 4 | 0.7 / C3 — publish the controlled cross-harness baseline | Parked with the frozen coding pack. |
| 5 | C5 — measure the completion gate | Parked with the frozen coding pack. |
| 6 | Token-economics read (was called A1) | Parked as **TE1**. |
| 7 | Narrow the tool catalogue (was called A2) | Parked as **TE2**. Blocked on TE1. |
| 8 | E4 — directory enumeration in TurboVault | Later. Conditional for step 8, only if the inbox depends on it. |
| 9 | E5 — stop the TurboMCP SSE reconnect storm | Later. External reliability work. |
| 10 | E2 — implement the inbox layer | Later. E4 must land first. |
| 11 | C4 — finish dedicated goal-view panes | Parked with the frozen coding pack. |
| 12 | JEV1 / CAS5 — TypeSafe Jev first wedge | Parked as order 14, A9. |

### CAS4 — use the system (parked)

This is operator time. It is not an implementation row, and it does not gate orders 1–13.

It closes in one of two ways when someone picks it up again:

1. The operator names a headache, bug, or behavior change, and the next PR does that one thing.
2. About a week of real use produces no code change. Record that in one short note.

Use the daemon you actually talk to, on current `main`. In the live config:

- `chat-default` is a Chat hat (`component = "main-agent"`, no domain). It is not listed in `[chat] agent_profiles`.
- The specialist hats you actually open are listed in `[chat] agent_profiles`. `operator` is the creator hat.
- `chat-search` stays a commented opt-in until you miss history search. The example is `config.example/policy.toml`.
- Optional: `[providers.fallback]` on the paid provider. Copy the shape from [`tuning.md`](spec/reference/tuning.md). The header is `[providers.fallback]`, a table inside the `[[providers]]` entry.

Write one note per issue. Keep the notes locally. Do not commit a scratch log. A note is ready for a PR when it names the behavior you saw and the behavior you want.

### Frozen coding pack (parked)

Do not start these while the coding pack is frozen. Step 3 is the design for that freeze, and it needs Forrest's approval before implementation. Until that design lands, these rows stay unselectable.

#### R1 — Codex-only daemon PR review dogfood

Use one repository and one writer. Start a PR as draft on a branch that is absent from the daemon host, mark it ready, and let the configured checks become green. Prove one clean COMMENT and one blocker COMMENT plus checklist and draft conversion. Restart between GitHub publication and ledger completion, then prove that marker reconciliation creates no duplicate. Push a new commit and prove that it does not run until a new `ready_for_review` transition arms that exact SHA.

Record the image SHA, PR/SHA review keys, GitHub review and checklist IDs, daemon restart evidence, and the absence of a second writer. Do not begin Slice 4 worker fallback until this proof passes. Kickoff: [`daemon-pr-review-kickoff.md`](future-work/daemon-pr-review-kickoff.md).

#### 0.7 / C3 — controlled cross-harness baseline

The experiment spec is [`cross-harness-baseline.md`](future-work/cross-harness-baseline.md). That file is the authority for what C3 is, what does not close it, the adapter gap, and the published-report bar.

Short form: instrument pinned Liberado, Pi, Hermes, and Deep Agents. Use the same task, repository commit, model, provider, sampling settings, and resource limits. Keep each harness's native system prompt and tool schemas. Run repeats where cost permits.

Report:

- Ship-gate and merge-ready rate.
- Cost per accepted result.
- p50 and p95 duration where the sample permits them.
- Human repair required.
- Trace-linked failure classes.

A single comparison without Hermes is evidence, not this baseline. Do not rank harnesses or change `max_turns` from that sample. Runner contract: [`harness-comparisons.md`](spec/reference/harness-comparisons.md). Cost-lever research: [`harness-study-2026-08.md`](future-work/harness-study-2026-08.md).

#### C5 — completion-gate measurement

Run the same controlled task set as C3 ([`cross-harness-baseline.md`](future-work/cross-harness-baseline.md)) with `[coder.gate] enabled` off and on. Measure accepted results, model calls, cost, and repair. The gate costs `1 + fresh_reviewers` model calls per attempt. Keep it default-off until the result supports a change.

#### TE1 — deployed token-economics read

Deploy the existing instruments, wait one day, and report:

- Offered and surviving MCP counts.
- Dispatcher cache-hit rate.
- Subagent and direct-execution shares.
- Total repeated calls.

Use `liberado-cost --json`. This item is measurement only. See [`token-economics-findings-2026-08.md`](future-work/token-economics-findings-2026-08.md). The logger is already at info. Do not change the catalogue in this item.

#### TE2 — tool-catalogue narrowing

Blocked on TE1. Change only the catalogue path that TE1 identifies. Do not rewrite prompt content while moving or narrowing blocks. Update `crates/cost/tests/journal_shape.rs` with any change to the latency journal shape.

#### C4 — dedicated goal-view panes

Add a role timeline, gate panel, and verifier panel to `crates/tui`. Gate votes already stream but currently render in the joined pane. Follow [`session-surface-contract.md`](spec/architecture/session-surface-contract.md).

### Later substrate work (not in the review order)

Selectable only after order 11, and only when the dependency named here is met. Step 8 names E4 as a conditional dependency of the task API. It is not required unless the inbox needs a directory listing.

#### E4 — TurboVault directory enumeration

The inbox layer needs a positive directory scope. In the TurboVault repository, implement one supported path: enable the required SQL query, add a positive `path_prefix` to search, or add a `list_notes(path)` operation. Record the upstream commit before E2 begins.

#### E5 — TurboMCP SSE reconnect storm

Diagnose and stop the idle read-error, stream-ended, reconnect loop in `turbomcp_http::transport`. The observed rate was about 50 reconnects per minute and displaced useful logs. Treat this as an external dependency and record the upstream commit.

#### E2 — inbox layer

E4 must land first. Implement the two capture surfaces and compare-and-swap clearing defined in [`inbox-spec.md`](spec/inbox-spec.md). Unflagged notes belong to the schedule; `#now` notes belong to the watcher. Reuse existing provenance and content-hash idempotency.

### Deferred, not selectable

#### C6 — repository map and context selection

Focused search is sufficient today. Do not schedule an always-on repository map until measurement shows that missing context, rather than missing files, limits accepted results. If the item reopens, keep goal-context ranking in the kernel and source-tree or symbol-graph work in the coding pack.

#### Coding-worker control plane

Liberado as scheduler over interchangeable coding CLIs. Draft: [`coding-worker-control-plane.md`](future-work/coding-worker-control-plane.md). Do not implement from that file. C3 is the evidence gate, and C3 is parked with the frozen coding pack. The native loop is one worker, not the thing to make dramatically smarter in the meantime.

## Branch and integration rule

Before creating a branch, record these fields in the local `current_unmerged_work.md` at the repo root (listed in `.git/info/exclude`, never committed):

- Base commit.
- Predecessor.
- Shared files.
- Merge order.

Stack only work that shares a dependency or integration point. Branch independent work from current `main`. After a predecessor merges, rebase dependent branches, rerun local gates, and require fresh GitHub CI.

## Required PR evidence

The repository PR template asks for:

1. Evidence that the backlog item is still open.
2. One executed defect mutation for each changed behavior.
3. Evidence from the real code path when it can be driven.
4. A kernel-or-pack placement decision.
5. Base, predecessor, shared-file, and merge-order details.

Run `just ci` before push. A mutation must be applied, observed to fail, and restored without using `git checkout` on a file that can contain uncommitted work.
