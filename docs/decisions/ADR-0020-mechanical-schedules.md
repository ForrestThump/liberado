---
kind: decision
status: accepted
authority: normative
domain: architecture
canonical_for: adr-0020
open_items: false
---

# ADR-0020: Mechanical Schedules

| Field | Value |
|-------|-------|
| Status | accepted |
| Date | 2026-09-25 |
| ID | ADR-0020 |

## Context

Scheduled work was a prose goal. Every firing paid for a model call, and the result was appended to the operator's chat. Morning and evening briefs were not read. A nightly vault backup has to run when the model is down, and it has to move with the daemon when Liberado is deployed on another machine.

## Decision

A schedule may set `job` to a built-in kind. The daemon runs that kind directly. It does not classify the goal and it does not start a session.

- `git-snapshot` commits the vault when it is dirty and pushes. It also runs once at startup unless `run_on_start = false`.
- `task-ping` reads open Obsidian Tasks lines from the vault and sends a ranked list. Done and cancelled lines are skipped. Due, scheduled, start, and recurrence markers on the line are shown. A clock on a due or scheduled date is included. Parsing and status come from TurboVault `parse_tasks`. The Obsidian Tasks global filter is loaded from `.obsidian/plugins/obsidian-tasks-plugin/data.json`; when that file is missing or unreadable, no global filter is applied. A line the task import took is read from its row in `liberado.db`, because that import drops the `#task` tag from the line. The note still holds the schedule, because a row has no time of day.
- `event-ping` reads Full Calendar frontmatter, and titled notes under `calendar/`, and sends events that overlap today through the next 7 days. It does not read CalDAV.
- `habit-ping` sends `habit_text` unchanged.
- `inbox-if-present` dispatches `goal` only when the capture file has text. An empty file does not call a model.
- `vault-reminder-tick` sends remind-marked tasks and calendar notes when local time matches a clock time on the note. It runs only while `[vault_reminders] enabled = true` (default false). Date-only tasks and all-day events stay on the digest jobs. Opt-in is `#remind` and/or `remind` / `reminder` set to a truthy value; the rightmost marker wins. A line the task import took is read from its row in `liberado.db`, and its reminder key is still built from the line.
- `weekly-spending-push` sends one Web Push for the previous Monday–Sunday spending totals. It runs only while `[weekly_spending] enabled = true` (default false) and an enabled days-and-at schedule names the job. It does not call a model.

"Today" follows `topology.timezone` (default `America/Chicago`). `cron_expr` stays UTC. Set `deliver = false` so the reminder is not also written into the sticky chat. Creating or editing a task or event is a vault markdown edit.

Reminders enqueue into the durable outbox (`<data_dir>/liberado.db`). Web Push is the default
when VAPID keys and a subscription exist; Telegram carries reminders only in `fallback` mode when
Web Push cannot. Cron mechanical jobs (`task-ping`, `event-ping`, `habit-ping`, `vault-reminder-tick`)
catch up once inside `[reminders].once_within` after a cursor exists; model schedules do not.
If reminder env vars are unset and Web Push cannot send, rows stay pending and visible in status.

A host crontab is not the product schedule. The daemon already owns the clock. The job body is `git` and the filesystem, not a second scheduler and not an agent.

## Consequences

Vault edits are reversible when `git-snapshot` can push. Permission zones stay a denylist for folders a snapshot cannot make safe (`00 - Meta`, `Legal`, `proposals`, `.git`). The chat cron delivery path is unchanged for schedules that have no `job`.

The process has to be running. A crash loses the fine-grained nightly commits until the next start, which commits whatever is dirty.

## Rejected alternatives

A host crontab as the only backup. It does not travel with a Liberado deploy.

An agent goal that decides whether to commit. That depends on the model the backup exists to outlive.

A config key that runs an arbitrary shell command. That is a remote-exec hatch on a daemon with a writable vault.

## Implementation and tests

- `crates/cron` carries the job on the event.
- `crates/daemon/src/jobs.rs` executes it.
- `liberado_notify::TelegramNotifier::from_reminder_env` is the reminder channel.

## Supersedes / superseded by

- **Supersedes:** (none)
- **Superseded by:** (none)
