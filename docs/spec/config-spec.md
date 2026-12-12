# Liberado Config Spec — One Resolved Model, Many Small Files, Fail-Fast

**Status**: Resolves Tier-3 Decision 14 (single source of truth for config / topology). Actionable.
**Owner**: Shiloh Mangus
**Last Updated**: November 29, 2026
**Related**:
- `liberado-architecture-decisions.md` (Decision 14; Decision 10 secrets; Decision 4 policy)
- Every companion spec contributes tunables (their "Tunables — single source of truth" tables)

---

## 1. Principles

1. **Single source of truth = one resolved, validated *model* — not one file.** Many small files are
   loaded and merged into one typed config object at daemon startup. Each individual *setting* is
   owned by exactly one place (the validator rejects duplicate ownership), so single-source-of-truth
   holds at the granularity that matters, without a monster file.
2. **Defaults live in code; config holds only the deltas.** Every tunable has a `Default` impl set to
   the value specced in its home document. The config file contains only what the user wants to
   *change* — a fresh install runs on an **empty or absent** config and still works.
3. **Fail-fast.** The merged config is validated *before* the daemon serves anything. Conflicts are a
   **load-time error, not a runtime surprise**.
4. **Out of the vault, homelab-local.** Config lives on the machine running the system; you `ssh` in
   to change it. It is never synced into the vault (boot-order chicken-and-egg; and a sync conflict
   or phone edit must never be able to alter the containment boundary).
5. **Agents do not write config.** No MCP, hook, dispatcher, or subagent has a capability to modify
   config files. The one exception is §4.5: the Automation Editor files a chat card, and Approve
   calls the schedule writer once. That call splices `[[schedules]]` only. It does not change
   grants. Cron still uses the boot copy until the process is recreated.
6. **Secrets are not config.** They live in env / systemd credentials and are referenced by name
   (Decision 10); raw secret values never appear in any config file.

## 2. The Three Kinds of Config

Config is three different concerns wearing one name; they have different owners, change cadences,
and risk profiles:

| Kind | Examples | Why it lives where it does |
|---|---|---|
| **Topology / wiring** | enabled MCPs/hooks, ports, socket paths, webhook URLs, model/provider selection | The daemon needs the whole picture to wire and boot. Homelab-local. |
| **Security policy** | zones, write-classes, capability grants, secret *references* | The containment surface (Decision 4). **Must be central + auditable in one place** — never scattered per-module, or a module could under-declare its own limits. |
| **Behavior tunables** | thresholds, settle windows, `MAX_*`, schedules | Benign (a wrong value degrades behavior, never breaches containment). Mostly defaults-in-code with optional overrides. |

## 3. File Layout & Precedence

Split by **concern**, not per-module (avoids file proliferation):

```
/etc/liberado/            (or ~/.config/liberado/ — XDG)
├── topology.toml         # wiring: components + enablement, transports, ports/sockets, models
├── policy.toml           # security surface: zones, write-classes, capability grants, secret refs
└── tuning.toml           # OPTIONAL overrides of code defaults; usually small or absent
```

- **Format**: TOML (Rust-idiomatic, unambiguous typing — avoids YAML's coercion surprises). Not in
  the vault, so consistency with Obsidian's YAML frontmatter is not a concern.
- **Table scope is positional.** A header such as `[main_agent]` owns every key after it until the
  next table header. Keep top-level keys such as `vault_path`, `obsidian_vault_name`,
  `daemon_socket`, and `provider` before the first table. This is wrong:

  ```toml
  [main_agent]
  delegation_mode = true
  provider = "openrouter" # main_agent.provider, not the global provider
  ```

  Liberado rejects unknown keys in `[main_agent]` so this mistake fails during config load instead
  of silently leaving the global provider at its `deepseek` default.
- **Merge precedence (lowest → highest):**
  1. **Code defaults** (the `Default` impls).
  2. **Config files** (`topology` / `policy` / `tuning`).
  3. **Environment variables** (`LIBERADO_*`).
  4. **CLI flags** (highest; for one-off overrides).
- Each setting resolves to the highest-precedence source that provides it; everything else falls back
  to the code default. This is why the files can be tiny.

## 4. Validation (the fail-fast contract)

A single loader merges all sources into the typed model, then runs **cross-cutting validation**
before anything starts. Examples of what it rejects:

- A capability or write-class that references a **zone not defined** in `policy`.
- A hook/MCP named in `policy` (grants) that **does not exist / is not enabled** in `topology`.
- **Port / socket-path collisions** across components.
- An enabled hook with **no trigger** (neither subscription routing nor a webhook/timer).
- A **secret reference** with no corresponding env/systemd credential present.
- **Duplicate ownership** of a setting across files.
- Unknown keys in `[main_agent]`, including top-level keys placed below that table header.
- Out-of-range tunables (e.g. `MAX_CONCURRENT_SUBAGENTS = 0`).
- An enabled `[[session_profiles]]` `provider` that is blank, names no `[[providers]]` row, or
  names a row whose `base_url` or `api_key_env` is empty. See §4.4.
- An enabled `[[session_profiles]]` `model`, a `[roles.<role>].model`, or a
  `[[providers]].fallback.model` whose id contains `/` when the provider that would receive it
  has a `default_model` with no `/`. See §4.4.

### 4.1 Shepherd review validation

Daemon-native review adds strict deployment checks:

- `[shepherd.review].harness_order` contains unique, nonempty worker IDs. It is required and cannot
  be empty when review is enabled for a `controller = "liberado-shepherd"` project.
- Each such writer project names a `[[shepherd.auth]]` row. When review is enabled, that auth row
  has a nonempty `expected_login` so publication can verify the authenticated forge identity.
- Both `[shepherd.review]` and `[[shepherd.auth]]` deny unknown fields. Misspelled publication or
  identity controls therefore stop config loading.

The Slice-4 order places `open_code` immediately after Codex. An enabled OpenCode review worker
must set `permission_mode = "deny_writes"` and either `pricing_policy = "zero_only"` or
`pricing_policy = "named"` with model `openrouter/deepseek/deepseek-v4-flash`. It is not an
OpenAI-compatible or free-router worker. `cursor-local` and `grok-build` are optional ids in the
same `harness_order` list; enable the matching `review_workers` row to use them first or as
fallbacks.

Surfaced two ways:
- **On daemon startup** — refuses to start, prints actionable errors.
- **`liberado config check`** — validates the merged config without starting the daemon (CI-able;
  run after any `ssh` edit before restarting).

## 4.2 Machine-owned overlays and install secrets

Two files live outside the three section files and are written by the running system, never by hand:

- **Grants overlay** (`<data_dir>/grants.overlay.toml`). When a human taps
  "Approve everywhere", the daemon appends the grant here - never into the
  hand-edited `policy.toml`. It lands on the component the requesting agent
  runs as, which a chat stamps onto its request; a request that names none
  falls back to its pool's component. At boot the overlay is parsed and its
  grants/zones APPENDED to the base policy (base entries keep priority, so
  the overlay can only add authority for a zone the base never declared),
  and the merged candidate is validated like any policy. It is deliberately
  soft: a missing overlay is the common case; a broken one is logged and
  ignored rather than blocking boot. Deleting the file revokes every such
  grant.
- **Proposal signing key** (`<data_dir>/.proposal-key`, 32 random bytes,
  generated on first use). Runtime downgrade proposals are signed with it
  for integrity. If it cannot be persisted, the run falls back to an
  ephemeral key and warns - proposals created then simply fail verification
  after a restart, which is the safe direction (rejected, not accepted).

## 4.3 Pack-section arrival is a composition contract

A value that parses is not a value the runtime uses. `[coder]` rides through
`liberado-config` as an opaque `toml::Value`. The coding pack assembles it with
`liberado_coder_core::CoderTuning::from_value` and `run_config()`. Literal
construction rules catch a surface that hard-builds `CoderRunConfig`. They
cannot catch a setting that defaults and is never the operator's value.

The contract is `crates/config/src/coder_tuning_arrival_tests.rs`. Each row
writes one safety-critical `[coder]` field into a real config directory, loads
it through `load_config`, assembles the run config, and observes the changed
runtime field. Covered today:

| `tuning.toml` key | Silent-default cost if it does not arrive |
|---|---|
| `[coder.gate].enabled` | completion gate stays off |
| `[coder.coder].max_turns` | turn budget ignores the file |
| `[coder.progress].read_only_turn_limit` | progress limiter uses the code default |
| `[coder.hashline].enabled` | hashline edits stay off |

Extend that table one field at a time. Do not add another config framework.

## 4.4 Session profile provider

An enabled `[[session_profiles]]` entry may name the backend that receives its model:

```toml
[[session_profiles]]
name = "dogfood"
model = "deepseek/deepseek-v4-flash"
provider = "openrouter"   # a [[providers]] name
```

`provider` is optional. Omit it and the slug goes to `topology.provider` (the daemon default).
The id is read from the profile on every turn. It is not copied onto the session grant, so an
edit applies to sessions that already pinned `model`. Restart the daemon after changing
`topology.toml`.

Load fails for the cases in §4. Disabled profiles are drafts and skip the check.

`list_models` is a live call, and load does not read API keys, so a provider's catalog is not
available here. The check uses the shape of the id instead. An id that contains `/`
(`deepseek/deepseek-v4-flash`) is a vendor/model id. It is accepted only when the provider
that will receive it has a `default_model` that also contains `/`. OpenRouter's shipped
default is `openai/gpt-4o-mini`. MiniMax (`MiniMax-M3`) and DeepSeek (`deepseek-chat`) do not.
A bare id is not checked. The turn error names the profile and the model if the backend
rejects it.

The provider is `provider` on the profile when set, otherwise `topology.provider`. The same
rule applies to `[roles.<role>].model` (that role's `provider`, or the global provider) and to
`[[providers]].fallback.model` (the named fallback provider). The error names the profile or
role, the model, the provider that would receive it, and every configured provider.

The first segment of the id is not a route. `deepseek/deepseek-v4-flash` is an OpenRouter slug.
The default provider table also contains a provider named `deepseek`, and that API does not
accept the OpenRouter slug. Routing on the prefix would send a valid OpenRouter id to the
direct API whenever both are configured. Set `provider` on the profile.

`Config::resolve_session_profile` returns `ResolvedProfile`, re-exported from `liberado-config`.
The WebUI rename ledger does not rewrite this file. A reader that only loads `topology.toml`
still sees the operator's names.

An unset API-key environment variable does not fail load. Validation does not read the process
environment, and a missing key on the default provider already boots the daemon watch-only.
Bootstrap warns. A turn on that profile fails and names the missing variable. The slug stays off
the default backend.

A profile that names a provider, including the daemon default, gets its own client when that key
is set. Only an omitted `provider` shares the face client.

### Delegation

`delegation` on `[[session_profiles]]` is optional.

- `delegation = true` or `delegation = false` is used as written.
- Omit the key and the profile inherits `topology.main_agent.delegation_mode`, except when the resolved grant is read-only.
- A read-only grant is non-empty and every capability is `Read` or `ReadSummary`. That profile resolves to `delegation = false`. `AskHuman` is not a read, so a coding chat that can ask a person still inherits.
- An empty grant is not read-only. It still inherits the daemon setting.

`delegate`, and a pre-turn dispatch hosted from that chat, gives the child the caller's grant narrowed to the `dispatcher` ceiling. `AskHuman` is then removed. The child is never wider than the caller.

### Turn budget

`max_turns` on `[[session_profiles]]` is optional. It is the face-agent tool-work ceiling for chat sessions on that profile. It replaces `[main_agent] max_turns` for those sessions. Omit it and the session keeps the main-agent ceiling (compiled default 8).

```toml
[[session_profiles]]
name = "budget-bot"
max_turns = 18
```

`0` fails config load. The message names the profile: `topology.session_profiles['budget-bot'].max_turns must be >= 1`. Disabled profiles are checked too.

The value is read from the live profile table on each turn. It is not copied onto the session grant. A restart applies an edit to sessions that already exist. Renaming a profile keeps the ceiling. This key does not change `direct_max_turns`, `subagent_max_turns`, `research_max_turns`, or a goal's own `max_turns`.

A finance profile's `prompt_append` should name the narrow read tools (`live_spending`, `upcoming`, `get_summary`, `list_loans`), tell the model to call `upcoming` once and not again with a longer horizon, and tell it not to promise a schedule cleanup unless a tool for that cleanup exists. This repository does not ship that profile.

### Private workspace tools

`workspace` on `[[session_profiles]]` is optional. The default is `true`.

```toml
[[session_profiles]]
name = "budget-bot"
delegation = false
workspace = false
```

- Omit the key, or set `workspace = true`, and a turn attaches `workspace_list`, `workspace_read`, `workspace_write`, `workspace_delete`, and `workspace_download` when the workspace root opens.
- `workspace = false` leaves those tools off that profile's turns. The turn log field `workspace` is false. A call to one of those names reaches the risk gate, which refuses it.
- The daemon loads every profile's `workspace` at boot. A turn on a named profile uses that table. Restart the daemon after you edit the file and an existing chat follows the new value. A profile with no table row uses the value stored on the session grant. A chat with no profile stays on.
- The same switch applies on the face path and on the direct path. `delegation = false` (a narrow chat such as `budget-bot`) uses the direct path.

## 4.5 Schedule file writer

`[[schedules]]` is the only schedule store. The daemon copies enabled rows into the cron task
at boot and does not hot-reload them. `liberado_config::create_schedule`, `update_schedule`,
and `delete_schedule` are the write path. They take a `topology.toml` path, or the config
directory that contains it. `schedule_topology_path` resolves that file from `config_dir()`.

On apply, in order:

1. If the file is missing or not writable, return that error and write nothing. A read-only
   mount (`/config:ro` in the homelab compose file) fails here.
2. Copy the file to a sibling `topology.toml.bak-<utc>`. If the copy fails, stop. The original
   stays.
3. Splice a `toml_edit` document. Touch only the `[[schedules]]` array: create a row, patch
   the named keys of the row with that name, or delete it. An update starts from the existing
   row and changes only the keys in the patch. It keeps every other key, unknown keys, and
   comments. Removing `job`, `habit_text`, or `deliver` requires those names in `remove`.
   An empty `goal` on a job row is refused. Leave comments and every other table in place. A
   serde rewrite of the whole file is not allowed — it drops the comment blocks and can move
   keys relative to tables.
4. Load the edited text with `load_config` (the boot loader) and therefore `Config::validate`
   (schedule, pool, and profile checks, plus the rest of the merged config). On error, leave
   the original file in place and keep the backup.
5. Write a temp file in the same directory and rename it over `topology.toml`.
6. Return what changed. Cron and `GET /api/schedules` still show the boot copy until the
   process is recreated (`docker compose up -d --force-recreate`). This function does not
   reload either.

The Automation Editor is the caller. `create_schedule`, `update_schedule`, and `delete_schedule`
in the face file a permission card and return. They do not call this writer. Approve on that
card calls it once. Deny writes nothing. A refused write (read-only config directory, or a
validation error) is returned as text on the card and in the chat. The writer still leaves the
original file in place. This path does not hot-reload cron or `GET /api/schedules`, and it does
not change the compose mount.

## 5. Where the Tunables Come From

Each companion spec already defines its tunables and defaults in a "Tunables (single source of truth
— Decision 14)" table. Those tables are the **authoritative list**; the `crates/config-loader` config
model mirrors them as typed fields with matching `Default`s. Concretely, the model aggregates:
- Capability/zone/write-class policy (Decision 4 / concurrency spec) → `policy.toml`.
- Concurrency: `window_secs`, `max_reaction_depth`, `retry_max`.
- Dispatch: `small_fanout`, `clarify_threshold_read` / `clarify_threshold_write`,
  `max_concurrent_subagents`, `detach_soft_timeout_secs`, `guidance_match_floor`,
  `subagent_isolation`. The dispatcher model is not a tuning key: it is
  `[roles.dispatcher].model` in `topology.toml`.
- Context policy: `max_goals`, `max_decisions`, `decision_recency_days`.
- Capture/inbox: paths, settle windows, flags, `ambient_sweep_schedule`, ignore globs.
- Maintenance/git: commit schedule, `stignore_machine_dirs`, maintenance schedule, prune/merge policy.
- Topology: component enablement, transports, ports/sockets, model/provider selection.

## 6. v1 Scope

- Typed config model in `crates/config-loader` with `Default`s = specced defaults.
- Layered loader (defaults → files → env → CLI) producing one validated model.
- Cross-cutting validation + `liberado config check`.
- Three concern files; all optional (empty/absent config boots on defaults, modulo the minimum
  topology + policy a real deployment needs — e.g. at least one vault path and the daemon socket).

**Deferred (v2+):**
- **Vault-resident tunables** (edit benign knobs from Obsidian on the phone, validated-on-change).
- **User-approval-gated config changes through the system** (agents proposing config edits for
  human approval). Out of scope for initial work — config changes are manual via `ssh`.

## 7. Open Questions — resolved

Both questions below were open as of June 2026; the implementation (`crates/config`) has since
settled them.

1. ~~Config dir location: `/etc/liberado/` vs `~/.config/liberado/`~~ — **resolved**: `config_dir()`
   uses the platform config dir (`dirs::config_dir()/liberado` — XDG on Linux, `%APPDATA%\liberado`
   on Windows), with `LIBERADO_CONFIG_DIR` as an explicit override and a development-convenience
   fallback that walks up from the running binary looking for a `config/` directory. No separate
   `/etc/liberado/` path.
2. ~~Separate files vs sections of one file~~ — **resolved as separate**: `topology.toml`,
   `policy.toml`, and `tuning.toml` ship as three independent files, matching §3's layout.

## 8. Gitignore policy

Local deployment overrides are never committed; only the starter examples are:

| Path | Git status | Purpose |
|---|---|---|
| `config.example/` | committed | Starter files |
| `config/*.toml` | `.gitignore`d | Local deployment overrides |
| `crates/*/config.example/` | committed | Per-crate examples |
| `crates/*/config/*.toml` | `.gitignore`d | Per-crate deployment overrides |

The shipped example is a contract, not a sketch. `crates/config-loader/tests/shipped_config_grants.rs`
parses `config.example/` itself. A fixture that builds its own grants would stay green while the
files we hand to a new deploy go wrong.

The shipped chat-default example (CAS3, [#278](https://github.com/ForrestThump/liberado/pull/278)) pins three facts on those files:

1. `topology.toml` names an enabled `chat-default` `[[session_profiles]]` entry with no `domain`
   (a chat hat) and `component = "main-agent"` (it borrows the face grant).
2. `chat-default` is not in the default `[chat] agent_profiles` set, so create stamps `Chat`.
3. `policy.toml` does not grant `ExecuteMcp = "chat-search"` to `main-agent`. The line is a
   comment on that grant. Uncomment it, and the `[[mcps]]` `chat-search` block in topology, to
   give Chat-shelf look-back. Off by default so a new deploy does not grow the face catalogue.

Product meaning: [`chat-agent-surface-mode.md`](architecture/chat-agent-surface-mode.md) §6d.

## 9. Mechanical schedules

A `[[schedules]]` entry with `job` set does not start a model session. The daemon runs the
built-in kind. Kinds are `git-snapshot`, `task-ping`, `event-ping`, `habit-ping`,
`inbox-if-present`, `vault-reminder-tick`, and `weekly-spending-push`. An unknown kind
is a load error. `habit-ping` requires `habit_text`. `inbox-if-present` requires `goal`,
and that goal runs only when the capture file has text. `vault-reminder-tick` is allowed
only while `[vault_reminders] enabled = true`. `weekly-spending-push` is allowed only
while `[weekly_spending] enabled = true`.

`git-snapshot` commits the vault when it is dirty and pushes. It also runs at startup unless
`run_on_start = false`.

`task-ping` reads Obsidian Tasks lines from vault markdown. It lists open `- [ ]` lines and
in-progress `- [/]` lines. It skips done (`- [x]`) and cancelled (`- [-]`). It reads Tasks
dates on the line: 📅 due, ⏳ scheduled, 🛫 start, and 🔁 recurrence. A due or
scheduled value with a clock (`YYYY-MM-DD HH:MM` or `YYYY-MM-DDTHH:MM`) is shown
as `at HH:MM`. Seconds are ignored. A start date after today hides the line. The list is ranked by Tasks priority (🔺, then ⏫, then 🔼, then
unmarked, then 🔽) and then by due date. Task parsing and status come from TurboVault's
`parse_tasks`. Global task filtering follows Obsidian Tasks settings loaded from
`.obsidian/plugins/obsidian-tasks-plugin/data.json` (`globalFilter` and `removeGlobalFilter`).
When that file is missing or unreadable, no global filter is applied. A tag filter is a token
match (`#task` does not match `#taskforce`). `task_limit` caps the list (default 10).

`event-ping` reads calendar notes from the same vault. A note counts when its YAML
frontmatter has `date: YYYY-MM-DD` and one of these is true:

- It sets a Full Calendar field: `allDay`, `startTime`, `endTime`, or `endDate`.
- It lives under a `calendar/` folder (any case) and sets `title`.

A recurring Full Calendar note (`type: recurring` or `daysOfWeek`) uses `daysOfWeek`
letters `U M T W R F S` (Sunday through Saturday, Thursday is `R`), plus optional
`startRecur` and `endRecur`. `completed: true`, `yes`, or a date skips the note.
`completed: false` or `null` keeps it. The message lists events that overlap today through
the next 7 days, at most 10. There is no CalDAV read and no second event store.

"Today" for both jobs is `topology.timezone`. The default is `America/Chicago`.
A row uses exactly one timing form. `days` plus `at` (`days = ["tue"]`, `at = "20:00"`) is
evaluated in `timezone`, or in `topology.timezone` when that field is omitted, so the clock
stays put across DST. A civil time inside the spring-forward gap fires one hour later. A civil
time inside the fall-back overlap fires once, at the later offset (standard time). `cron_expr`
is a seven-field expression, seconds first. Its fields are UTC unless `timezone` is set, in
which case they are civil time in that zone. Set `deliver = false` on these schedules. The job sends on
`LIBERADO_REMINDER_BOT_TOKEN` and `LIBERADO_REMINDER_CHAT_ID`. It does not append to the
Telegram-bound chat, and it does not start a session. If the reminder variables are unset, the
job still runs and the text is logged.

### Task hierarchy in the digest

`task-ping` reads the list structure of a note as well as the lines. A task that
sits inside another task is a child of it. The rules follow the Obsidian Tasks
plugin:

- The parent of a task is the closest task that holds it.
- Plain bullets, and checkboxes that are not tasks, are skipped on the way up
  to that parent. A checkbox is a task when a task row in `liberado.db` stands
  for its line, or when the global filter accepts it. The one-time import
  stores that row and then drops the `#task` tag from the line, so the filter
  no longer sees such a line.
- A heading ends the nesting, at every level, even when the heading is
  indented. So does a line that is not a list item, at an indent of its own or
  less.
- A fenced code block holds no list items.
- The hierarchy never crosses a note.

A task that is done is still a parent. Its open child names it, so a child of a
finished task still says where it came from.

The digest keeps the tasks flat, like Tasks does by default. A nested task is an
entry of its own, in the same ranking as every other task. Two hints carry the
structure:

- a child entry carries `under:` and the texts of its ancestors, outermost
  first, for example `under: Plan trip › Book flights`;
- a task that holds open tasks says how many, for example `2 subtasks`.

The `under:` hint is cut at 80 characters, so it stays on one line.

This note:

```markdown
- [ ] Plan trip #task 📅 2026-12-01
    - plain note bullet
    - [ ] Book flights #task 🕘 09:00 📅 2026-11-30
        - [ ] Pick dates #task
- [ ] Unrelated #task
```

reads as:

```text
1. Book flights — due 2026-11-30 at 09:00 — under: Plan trip — 1 subtask — Tasks/Home.md
2. Plan trip — due 2026-12-01 — 2 subtasks — Tasks/Home.md
3. Pick dates — under: Plan trip › Book flights — Tasks/Home.md
4. Unrelated — Tasks/Home.md
```

A task without hierarchy reads exactly as it did before: no `under:` hint, and no
subtask count.

### Intentional differences from the Obsidian Tasks plugin

Liberado reads the same lines as the Obsidian Tasks plugin, with two deliberate
differences.

**The global filter is a token match, not a substring.** The Tasks plugin takes
its global filter as a case-sensitive substring of the task text, so `#task`
also picks up `#taskforce`, `#tasks`, and `#task/sub`. Liberado matches the
whole `#task` token, so those three stay out of the digest. A `#task` followed
by other text, or by a wikilink, still counts, because the token itself is
there.

**Times of day are read.** Tasks does not support a time of day: it stores
midnight, and a clock after `📅 YYYY-MM-DD` keeps the plugin from reading the
date at all. Liberado reads a clock after `📅`, `⏳`, or `🛫`, shows it as
`at HH:MM`, and fires the reminder tick on the minute.

Write the clock before the date when one line has to work in both places:

```markdown
- [ ] Book flights #task 🕘 09:00 📅 2026-11-30
```

Tasks reads the date from that line, and so does Liberado, which also reads the
clock. A line that ends with the date and carries the clock after it
(`📅 2026-11-30 🕘 09:00`) is read by Liberado and loses its date in Tasks.

### Obsidian deep links — `obsidian_vault_name`

Optional top-level string in `topology.toml`. The notification detail API and WebUI embed it in
`obsidian://open?vault=…` links for vault-sourced reminders. When omitted, the basename of
`vault_path` is used.

### Timed tick — `[vault_reminders]`

```toml
[vault_reminders]
enabled = false   # master switch; default false
tasks = true      # used only while enabled
events = true
completions = false  # task-completion log; default false
```

`completions` writes one row to `liberado.db` each time a vault task goes from open to
done. It stays off until you set it true, and the master switch must also be on. The tick
logs every task line, not only `#remind` lines. A line is a task when a task row in
`liberado.db` stands for it, or when the Obsidian Tasks global filter accepts it. The
one-time import stores that row and then drops the `#task` tag from the line, so the
filter no longer sees such a line. A line that is neither is ignored. The same folders are
skipped as `task-ping`.

The time on a row has three precisions:

- `tap` — Done was pressed in Liberado. The time is that press, to the second. A one-off
  line is checked and gains ` ✅ YYYY-MM-DD` for that press's local date. The date is
  written where Obsidian Tasks writes it: after the other task fields and before a
  trailing `^block-id`. A line that already has ✅ is not stamped again. The next tick
  copies the Done time when the outbox row was resolved in the last 15 minutes, and
  stores that ✅ date on the same row. It does not add a second row. A line that
  contains 🔁 is not checked and gains no ✅. Done writes the row at the press and
  leaves the line open, so the series does not end and the tick does not write a
  second row.
- `tick` — the box changed in the vault and the minute tick noticed. The time is detection
  time: about a minute, plus sync delay. Sync is seconds when both devices are online and
  hours when the phone was offline.
- `date` — the new checked line has a ✅ date earlier than the detection's local date, and
  the snapshot had no closed copy of that task. The stored time is local noon of the ✅
  date. That is a date, not a clock time.

Rows are kept. Unchecking sets `voided_at`. The outbox prune does not delete them.
Read them with `GET /api/completions`. The first tick after the flag is turned on only
stores a baseline and writes no rows.

`vault-reminder-tick` walks the same vault folders as `task-ping` and `event-ping`. It
sends only notes that opt in. The rightmost marker wins:

- `#remind` as its own tag (any case). `#reminder` does not count. `#remind/trash` does.
- Dataview `remind::` or `reminder::`, or YAML `remind:` / `reminder:`.
  Truthy values are `true`, `yes`, `y`, `1`, and `on` (any case, optional quotes).
  Any other value opts out.

On a task the marker is on that line. On a calendar note it may be in frontmatter or
the body. A task fires when local time matches the first anchor that is present:
📅 due, then ⏳ scheduled, then 🛫 start. That anchor must include a time
(`YYYY-MM-DD HH:MM` or `YYYY-MM-DDTHH:MM`; seconds are ignored). A date with no time
does not fire in the tick. The morning digest lists those. An event fires when it has
`startTime` (a recurring note uses the same weekday expansion as `event-ping`) and
local time matches that clock on the occurrence date. All-day notes do not fire here.
Task parsing uses the same TurboVault `parse_tasks` path as `task-ping`, and the same rule
decides what is a task: a task row in `liberado.db` stands for the line, or the Obsidian
Tasks global filter accepts it. A remind-marked line that is neither does not fire.

The schedule is one UTC minute, for example `0 * * * * *`, with `deliver = false`.
The daemon records fired minutes in `vault-reminder-fires.json` under the data dir,
outside the vault. There is no second task store and no model call. A habit ping such
as tuesday-trash can retire once that task carries `#remind`.

Creating or editing a task or event is a vault markdown edit. TurboVault already writes
those notes. This path has no separate notification record.

### Durable delivery — `[reminders]`

Mechanical reminders enqueue into `<data_dir>/liberado.db` (same file as the outbox). Missing
`[reminders]` uses defaults: Web Push when VAPID keys and at least one subscription exist;
otherwise Telegram fallback (`channels.telegram.mode = "fallback"`). See `docs/spec/reference/tuning.md`.

```toml
[reminders]
once_within = "6h"          # cron catch-up window for mechanical jobs
max_attempts = 8
max_catchup_per_boot = 20

[reminders.channels.telegram]
mode = "fallback"           # fallback | always | off

[reminders.channels.matrix]
enabled = false
```

Vault `#remind` idempotency keys are `remind/{task|event}/{path}/{anchor}/{local-minute}/{id}`
with fan-out suffix `/{channel}/{target}`. Schedule cursors live in `schedule_cursor` and advance
only after enqueue commits. First boot anchors at `now` without backfill.

**Operator setup:** generate keys with `liberado config vapid-keys`, install them only in the
homelab environment (never GitHub), expose the WebUI with Tailscale serve (e.g.
`tailscale serve --bg --https=8444 http://127.0.0.1:4201` — needs operator approval), install the
PWA (Android Chrome install; iPhone Share → Add to Home Screen, iOS 16.4+, open from the icon),
owner sign-in → Notifications (check permission, service worker, and local subscription status on
the page) → enable push, send test. Persist `<data_dir>` across container
recreates so `liberado.db` survives.

See ADR-0020.

### Weekly spending — `[weekly_spending]`

Off by default. The job sends one Web Push for the Monday–Sunday week that just
ended. It does not call a model. List every day on the schedule so a missed Monday
still sends later that week, once. A week that is still unsent after the next Monday
at the open clock is not backlogged.

```toml
[weekly_spending]
enabled = false
timezone = "America/Chicago"
unmapped = "count"           # or "ignore"
unmapped_bucket = "Everything else"
exclude = ["Rent", "Tithing", "Utilities", "Loans", "Insurance", "Subscriptions", "Inference", "Payroll", "Transfers", "Credit Card", "Medical"]

[[weekly_spending.buckets]]
name = "Groceries"
weekly_dollars = 240
categories = ["Groceries"]

[[weekly_spending.buckets]]
name = "Everything else"
weekly_dollars = 110
categories = ["Dining Out", "Vending", "Housewares", "Fuel & Gas", "Entertainment", "Home Improvement", "Pet Care", "Travel", "Uncategorized"]
```

A missing table uses those defaults, including the two buckets. `buckets = []` with
`enabled = true` is a load error. Category match is the trimmed name, with no case
fold. A category in two buckets, or in a bucket and `exclude`, is a load error.
`weekly_dollars = 0` and a blank bucket name are load errors.

`unmapped = "count"` is the default. A category that is not in a bucket and not in
`exclude` is added to `unmapped_bucket`. The job still logs each of those categories
with its signed cent amount. One category is `Shipping $5.55`. Several are
`Shipping $12.00, Postage $4.00`. A net credit is negative, for example
`Shipping -$2.50`. Zero cents is not logged. `unmapped = "ignore"` leaves that
spend out of the totals and still logs the name and amount. `count` requires
`unmapped_bucket`, and that name must be a bucket. The default name is Everything
else, which is one of the default buckets. If you omit the key, the loader fills
Everything else. Shipping is unmapped in the live books, so it counts toward
Everything else unless you set ignore.

The spend side is `GET /api/v1/spending/by-category`. That route already drops
transfers, split parents, split rows, and positive amounts. Refunds come from
`GET /api/v1/transactions` with `min_amount_cents=1`, paged at `limit=2000` and
`offset`. Income flags come from `GET /api/v1/categories`. A positive row reduces
its category when the name is non-empty, is not `Uncategorized`, is not an income
category (the category or its group has `is_income`), and is not in `exclude`.
Empty and `Uncategorized` positive rows are skipped. The log records only the count.

Each bucket line is `name $spent of $budget ($left left)` when the rounded spend
is at or under the budget, and `name $spent of $budget (over by $over)` when it
is over. Cents in a bucket are summed, then rounded once (nearest dollar, half
away from zero). A net credit is shown as `$0` spent, and the full budget is left.
The fresh-week clause stays `$240 groceries, $110 everything else`.

The schedule uses `days` and `at`, with an empty `cron_expr`, in the same IANA zone
as `[weekly_spending].timezone`. Only one enabled row may name the job. A disabled
row may still name it. The row is checked even while the table is off, so a typo
fails at load. Set `deliver = false`. The open clock defaults to 07:00 when the
enabled row is missing. The message covers the previous Monday through Sunday once
local time is at or after that clock on Monday, and also on Tuesday through Sunday.
Before the clock on Monday, the message is still the week before.

Spend comes from the budget service. Set `LIBERADO_BUDGET_API_URL` and
`LIBERADO_BUDGET_API_KEY` in the homelab env file on node-ai. Do not commit them.
The key is sent as `X-API-Key` and is never logged.

Web Push needs `LIBERADO_VAPID_PUBLIC_KEY`, `LIBERADO_VAPID_PRIVATE_KEY`, and
`LIBERADO_VAPID_SUBJECT` (`mailto:…`) in that same env file. Generate a pair with
`npx web-push generate-vapid-keys` or `liberado config vapid-keys`. If any value is
missing or invalid, pushes stay off and the daemon logs the variable names, not the
values. iOS needs the WebUI on a real HTTPS origin. On node-ai the WebUI listens on
port 4201. Expose it with Tailscale Serve, for example
`tailscale serve --bg --https=443 http://127.0.0.1:4201`. This repo does not change
the homelab compose file.

A later change may add a midweek alert when a bucket is already over, or pacing
more than 25% over. That alert is not per transaction, and it is not this job.

## 9a. Direct cron dispatch (`direct = true`)

A `[[schedules]]` entry may set `direct = true` to skip the router (classifier) model and
execute the schedule's `goal` verbatim under the configured grant. Default `false` (today's
behaviour — every schedule routes through the dispatcher).

Why a cron would opt in: the router's job is to disambiguate human chat into Execute /
Clarify / Skip. For an unattended cron with a fully-specified `goal` the router adds nothing,
and a router parse failure (the `UnusableOutput` branch — `liberado-dispatcher`'s `classify`
fallback) degrades to `Clarify`, which fails closed for an unattended trigger that lacks
`AskHuman`. The session finishes as `Failed` with no work done and no recoverable signal.
`direct = true` removes that whole failure mode for the schedules that can describe themselves.

**Scope of the opt-in is the schedule only.** `HookConfig` does not carry a `direct` field;
hook firings keep routing through the dispatcher until a future config schema adds one.

Behaviour:

- The dispatcher synthesizes `ExecuteDirect { seed_calls: [], relevant_mcps: [], confidence:
  1.0 }`. No router / procedural-memory short-circuit / classifier call happens for this
  schedule's firings — the assertion
  `direct_dispatch_bypasses_the_router_and_synthesizes_execute_direct` in
  `crates/dispatcher/src/direct_tests.rs` proves no provider call landed on the mock. The
  hub-attached production path is the same shape: `a_schedules_direct_flag_reaches_the_goal_spec`
  in `crates/daemon/src/tests/helpers.rs` pins that the event's flag reaches `GoalSpec.direct`,
  and `hub_path_with_direct_true_skips_the_router` in `crates/dispatch-pack/src/lib_tests.rs`
  pins that the pack then forwards it as `DispatchRequest.direct` (any router call would fail
  on the empty mock).
- The post-classification pipeline still runs: `enforce_narrow_direct_tools`,
  `sanitize_decision_mcps`, the guard pipeline (capability / consequence / zone / depth / confidence).
  `direct = true` does **not** weaken any structural guard. The synthesized `ExecuteDirect`
  has empty `seed_calls` and empty `relevant_mcps`, so the magnitude / risk-waiver targets the
  heuristic checks are empty, and a sweeping goal text is the case that triggers the
  magnitude downgrade (see `direct_dispatch_still_runs_the_magnitude_guard`).
- `[[risk_waivers]]` cannot rescue an empty-seed direct `ExecuteDirect`: the waiver list keys
  off concrete tool/mcp calls, not goal text, and there are no calls yet. **Reach for risk
  waivers when the goal will fan out to tool calls** (e.g. wide vocabulary matches the
  configured MCPs). For an empty-seed direct run the levers that actually matter are:
  - **do not write sweeping goal text** — the magnitude heuristic still trips on phrases like
    "delete everything", "wipe", "reset", "all of my notes";
  - **set `max_turns`** on the schedule so the executor has a tight envelope even with no
    seeds;
  - **use a narrow `profile`** so the grant carries only the MCPs the goal actually needs.
- The grant is whatever `profile` (the schedule's hat) resolves to. Pair `direct = true` with
  a narrow `profile` so the executor only sees the tools it needs.

The flag is plumbed through the cron crate onto `Event.payload.data["direct"]` and read
back in `crates/daemon/src/helpers.rs::reaction_goal` onto the `GoalSpec`. The dispatch pack
reads `GoalSpec.direct` (`crates/dispatch-pack/src/lib.rs`) and forwards it as
`DispatchRequest.direct` to the dispatcher. That is the path the cron firing actually
takes in production: `Daemon::react` → `react_via_hub` → `reaction_goal` → `GoalSpec` →
dispatch pack → `Dispatcher::route_or_bypass`. The earlier `daemon::dispatch_request` only
saw the unattached call shape and is **not** the production route.

## 9b. Schedule catch-up (`catch_up`) and dead-man alert (`dead-man-ping`)

A `[[schedules]]` entry may declare `catch_up` to control replay across daemon restarts:

- `"skip"` — never replay missed fires.
- `"once_within"` — replay only the latest missed fire within `[reminders].once_within`.
- `"once_within(<duration>)"` — replay only the latest missed fire within a per-schedule duration (for example `"once_within(2h)"` or `"once_within(30m)"`).
- `"all"` — replay every missed fire within the boot window, capped by `[reminders].max_catchup_per_boot`.

When `catch_up` is omitted, mechanical reminder jobs (`task-ping`, `event-ping`, `habit-ping`, `vault-reminder-tick`, `dead-man-ping`) default to `once_within`, and all other schedules default to `skip`. Every schedule persists its cursor (`schedule_cursor.last_fire_utc`) in `liberado.db` on firing so restarts never replay already-handled fires.

`job = "dead-man-ping"` is a mechanical schedule kind that emits a daily "Liberado alive" reminder (or custom `habit_text`) through the durable reminder outbox without starting a model session.

## 10. Life API vault paths (`[life]`)

`topology.toml` accepts an optional `[life]` table configuring the vault paths used by `liberado-life`, `/api/life/*`, `/mcp/life`, and `liberado-life-mcp`:

```toml
[life]
tasks_inbox = "Tasks/Inbox.md"
habits_file = "Life/Habits/Habits.md"
calendar_dir = "calendar"
daily_note_pattern = "Journal/{YYYY}/{MM}/{DD}.md"
```

All four fields are validated at config load as safe vault-relative paths (no leading `/`, no `..` traversal), and `daily_note_pattern` must contain `{YYYY}`, `{MM}`, and `{DD}`.

`tasks_inbox` is the default source path stored on a new task. The task row is in `liberado.db`. Create, complete, and snooze do not rewrite that note. Habit list, check-in, and streak read and write `liberado.db`. `habits_file` is left in place and is not imported. Events and daily notes still use their Markdown paths.


