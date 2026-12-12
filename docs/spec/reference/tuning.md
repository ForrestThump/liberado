# Tuning reference — every knob, and which ones need a rebuild

**Who this is for**: you, at 2am, when the daemon did something surprising and you want to change it
without reading Rust.

The short answer to *"is this baked into the binary?"* is: **almost nothing is.** Models, budgets,
timeouts, MCPs, schedules, grants, zones and delivery all live in TOML that the daemon reads at boot.
A handful of safety and loop-control constants are compiled in, and they are listed at the bottom
with the reason each one is not a config field.

---

## 1. Where config lives

Three files in one directory. The daemon resolves that directory in tiers,
first match wins (`liberado_config::config_dir`):

1. `$LIBERADO_CONFIG_DIR`
2. the platform config dir (`~/.config/liberado`, `%APPDATA%\liberado`)
3. the directory containing the running binary

| File | Owns |
|---|---|
| `topology.toml` | *What exists* — vault path, timezone, providers, models, per-role overrides, MCPs, cron schedules, webhooks, pools, session profiles, the report sink |
| `policy.toml` | *Who may do what* — zones and their write classes, per-component capability grants |
| `tuning.toml` | *How it behaves* — thresholds, budgets, timeouts, intervals. Every field has a default; the file is optional |

**On the homelab, config is a host mount. Deploy ships code, not those files.** `setup.sh` and
`just deploy-homelab` leave `topology.toml` and `policy.toml` in place. The copies in
`deploy/homelab/config/` are a mirror for review. To change live config:

```bash
# edit ~/homelab/services/liberado/config/{topology,policy}.toml on the box, then
cd ~/homelab/services/liberado && docker compose up -d --force-recreate   # no rebuild
```

Then confirm it took, in-container (the box also applies a machine-owned grants overlay that is not
in the repo, so a local check can disagree):

```bash
ssh <box> 'docker exec -e LIBERADO_CONFIG_DIR=/config liberado liberado config check'
```

---

## 2. The knobs you will actually reach for

### HTTP control plane — `[api]` in `topology.toml`

The daemon listens on `127.0.0.1:4201` by default. Override with `LIBERADO_BIND`, then
`[api] bind`, then the legacy `LIBERADO_PORT` (loopback only). A non-loopback bind without
any credential configured refuses to start.

```toml
[api]
bind = "127.0.0.1:4201"
human = { env = "LIBERADO_HUMAN_TOKEN" }   # owner: WebUI sign-in, approvals, profiles

[[api.clients]]
name = "cli"
token = { env = "LIBERADO_API_TOKEN" }     # native clients listed below

# Optional: exact origins for cross-origin dev (e.g. `dx serve` on :8080 → API on :4201)
# allowed_origins = ["http://127.0.0.1:8080"]

# Optional: passkey sign-in for the WebUI (requires https or localhost in the browser).
# [api.webauthn]
# rp_id = "homelab-node-ai.mermaid-halfbeak.ts.net"
# origins = ["https://homelab-node-ai.mermaid-halfbeak.ts.net:8444"]
# rp_name = "Liberado"
```

Never put token values in TOML — only `env` or `file` references. `GET /api/health` stays
unauthenticated for health checks; everything else needs the human session (browser cookie +
`X-Liberado-CSRF` on writes) or `Authorization: Bearer` with a client token.

Native clients that send that bearer when `LIBERADO_API_TOKEN` is set: the TUI, `liberado chat`,
the operator dogfood MCP, acp-bridge face mode (`liberado-acp`, including Zed and Paseo), and
`liberado shepherd`. Point the variable at one `[[api.clients]]` token when `[api]` credentials
are configured. Leave it unset when the daemon has no `[api]` table; those clients then send no
`Authorization` header. Shepherd attaches the token only to its daemon goal calls (`GET` and
`POST` `/api/goals`). Its GitHub calls use `gh` and do not receive this token.

**Upgrade (step 1):** add `[api]` before exposing the daemon beyond loopback. Set
`LIBERADO_HUMAN_TOKEN` and at least one `[[api.clients]]` secret. Point Compose at
`127.0.0.1:4201:4201` and change healthchecks to `/api/health`.

### Models and per-role tiering — `topology.toml`

```toml
provider = "openrouter"          # which [[providers]] entry supplies inference
```

#### Declaring inference backends — `[[providers]]`

Every backend is one `[[providers]]` entry. The daemon builds a single `OpenAiCompatibleProvider`
per role and routes through the entry whose `name` matches `topology.provider` (or a per-role
override). Adding a backend the system has never shipped with — OpenAI direct, Groq, Together,
MiniMax, anything OpenAI-compat — is one new entry here, no Rust change.

```toml
[[providers]]
name = "minimax"
base_url = "https://api.minimax.io/v1"
default_model = "MiniMax-M3"
api_key_env = "MINIMAX_API_KEY"
model_env = "MINIMAX_MODEL"                    # optional — env override of default_model
extra_client_error_status = []               # extra 4xx codes this backend returns as client errors (e.g. OpenRouter's 402)

# Cross-provider fallback. When the primary's *initial response* status is in `on_status`, the
# same request is retried once on `fallback.provider` with `fallback.model` substituted. Codes
# NOT in `on_status` — notably 400/401/403/404/422 — are returned to the caller unchanged, so
# config and auth errors are never silently downgraded to a different provider. Streaming
# replies that start OK and fail mid-stream cannot be retried (intrinsic to streaming).
[providers.fallback]
provider = "openrouter"                       # must match another [[providers]] name; no self-reference
model = "deepseek/deepseek-v4-flash-0731"     # optional — overrides the fallback provider's default_model
on_status = [402, 408, 425, 429, 500, 502, 503, 504]   # optional; this is the default
```

`extra_client_error_status` folds a backend's own 4xx codes into the same `InvalidRequest` bucket
as the common 400/401/403/404/422 set — it changes error *classification*, not whether the call
retries. The fallback trigger set is separate and lives on `[providers.fallback]`.

#### Per-role tiering — `[roles.*]`

```toml
[roles.dispatcher]               # roles: main_agent | dispatcher | subagent
model = "deepseek/deepseek-v4-flash"
temperature = 0.0
reasoning = "off"                # off | low | medium | high
```

Unset fields inherit the global `provider` and its default model. This is the single biggest cost
lever — a cheap router with a strong worker.

**`[roles.*]` takes a free-form slug and is not checked against anything.** Whatever string you
write is sent to the provider as-is. That is deliberate — it lets you point at a model the day it
ships — but it means a typo surfaces as a provider error at first use, not at boot.

### The model catalog — `[[models]]`

Separate from `[roles.*]`, and easy to conflate. `[roles.*]` says *which slug to call*; `[[models]]`
says *what we know about a slug*. Declaring a model is what makes the daemon able to price it and to
size its context window.

```toml
[[models]]
name = "deepseek/deepseek-v4-pro"   # must match the provider slug EXACTLY to be found
tool_calling = true
structured_output = true
context_window = 128000
tier = "control_plane"              # control_plane | work_plane
# Optional — USD per 1,000,000 tokens. Read at query time; never written to the journal.
input = 0.14
output = 0.28
cached_input = 0.014
```

The first five fields are required; a `[[models]]` entry missing any of them fails config load.
`cost` is an optional coarse ranking hint and is **not** money — the three rate fields are.

Declaring a model buys you exactly two things:

| Declared | Unlocks |
|---|---|
| `context_window` | percentage-based compaction triggers (below). Without it, every conversation uses the hard 48k fallback |
| `input` / `output` / `cached_input` | `liberado-cost` can price that model. Without them it reports tokens with **unknown** cost — never a silent `$0.00` |

Rates are optional individually. A model with only `input` and `output` prices its uncached and
completion tokens and falls back to the `input` rate for cached tokens; anything genuinely
unrateable is reported as unknown rather than guessed.

**`[model_roles]` is the checked path.** Where `[roles.*]` is free-form, `[model_roles]` assigns a
*declared* model to a role and is validated at load against that role's capability floor (Decision
13): the dispatcher requires `structured_output = true`, main agent and subagent require
`tool_calling = true`. Referencing an undeclared model, or one that misses its floor, refuses to
boot rather than breaking the dispatch protocol at runtime.

```toml
[model_roles]
dispatcher = "deepseek/deepseek-v4-flash"   # must be a [[models]] name, and must be structured
```

**An empty `[[models]]` list is legal and is the default.** Nothing breaks — you get unpriced cost
reports and 48k compaction everywhere. That is the state a fresh deployment is in.

### Context compaction — `topology.toml`

```toml
[main_agent.compaction]
enabled = true                   # default ON; a reliability guard that is opt-in is off in practice
trigger_pct = 0.75               # fraction of the model's context_window
# trigger_tokens = 48000         # absolute; when set, overrides trigger_pct globally
keep_recent_turns = 3            # user turns kept verbatim after the summary
summary_max_tokens = 1024        # cap on the summary, so the cure can't become the disease
tool_result_max_chars = 2000     # per-tool-result truncation in the summarizer's transcript

[main_agent.compaction.models."deepseek/deepseek-v4-pro"]
trigger_tokens = 96000           # this model only; absolute wins over any percentage
```

Triggers are **absolute estimated-token counts**, resolved per model at boot. Estimation is
`chars / 4 × 1.3` — deliberately a little conservative, because provider tokenizers undercount code
and JSON.

Resolution, first match wins:

| # | Source | Condition |
|---|---|---|
| 1 | `[main_agent.compaction.models."<slug>"].trigger_tokens` | per-model absolute |
| 2 | that model's `trigger_pct` × its `[[models]].context_window` | per-model pct, model declared |
| 3 | `[main_agent.compaction].trigger_tokens` | global absolute, when set |
| 4 | global `trigger_pct` × the model's `context_window` | model declared |
| 5 | **48,000** | fallback — no declared window, no absolute |

Each conversation resolves against **its own** model, not a single process-wide number: a chat
pinned to a 128k model and one on a 64k model get different thresholds, and swapping the daemon-wide
face model retunes only conversations that never pinned one.

`keep_recent_turns` is anchored on user messages, which is what guarantees an assistant's
`tool_calls` and its `tool` results can never be split across the summary seam.

### Cron schedules — `topology.toml`

```toml
[[schedules]]
name = "evening-debrief"
enabled = true
cron_expr = "0 55 1 * * * *"     # SECONDS MINUTES HOURS DOM MONTH DOW YEAR — UTC unless timezone is set
goal = """…"""                   # the prompt; the daemon prepends "Local time: …"
```

Prefer a structured row when the trigger is a weekday and a clock:

```toml
[[schedules]]
name = "tuesday-trash"
days = ["tue"]                   # mon tue wed thu fri sat sun
at = "20:00"                     # 24-hour HH:MM, civil time
timezone = "America/Chicago"    # optional; defaults to topology.timezone
```

Exactly one of `cron_expr` or `days` + `at`. The structured form is evaluated in its timezone,
so 20:00 stays 20:00 across DST. `cron_expr` is UTC unless that row also sets `timezone`.
`topology.timezone` still stamps the "Local time: …" line onto the goal.

`liberado-config` can create, update, or delete one `[[schedules]]` row without rewriting the
rest of the file (`docs/spec/config-spec.md` §4.5). It first copies `topology.toml` to
`topology.toml.bak-<utc>`. It then edits only that array, so comments and every other table
stay. The edited text is loaded with the boot loader and `Config::validate`. A validation
error leaves the original file and keeps the backup. The commit is a temp file renamed over
`topology.toml`. The call does not reload cron or the schedules HTTP list. Recreate the
process before the new row can fire. If the file is not writable, the call writes nothing.
The homelab mount is `/config:ro`, so the bytes that matter are the host file, and an
in-container write refuses until that directory is writable.

To test a schedule without waiting: set `cron_expr` a few minutes out, `up -d --force-recreate`,
watch, then restore. Verify the restore.

### Mechanical reminders — vault notes, not the Telegram-bound chat

`task-ping`, `event-ping`, `habit-ping`, and `vault-reminder-tick` do not call a model. They send through
`LIBERADO_REMINDER_BOT_TOKEN` and `LIBERADO_REMINDER_CHAT_ID`. That is a second bot. The Telegram-bound
chat uses `LIBERADO_TELEGRAM_*`. Set `deliver = false` so the schedule does not also push a
session summary into the Telegram-bound chat.

The Matrix room is separate. It starts only when `LIBERADO_MATRIX_HOMESERVER`,
`LIBERADO_MATRIX_AS_TOKEN`, `LIBERADO_MATRIX_HS_TOKEN`, `LIBERADO_MATRIX_OWNER`, and
`LIBERADO_MATRIX_MAIN_ROOM` are all set. None of them set leaves the daemon as it is.
The values are environment variables, not `config.toml`. The hookup is in
[`deploy/homelab/README.md`](../../../deploy/homelab/README.md).
Agent DMs are not the reminder path. `@liberado_pings` is not provisioned. The slug
`pings` is reserved for a later notification room. Reminders stay on the reminder bot.

`weekly-spending-push` does not call a model. It sends one Web Push for last week's
spending while `[weekly_spending] enabled = true`. The default is off. Keys and the
budget URL live in the homelab env file, not in git. See config-spec §9.

`[vault_reminders] enabled` defaults to false. The minute tick does nothing until that
switch is on. `tasks` and `events` default to true and apply only while the switch is on.
`completions` defaults to false. While it is false the tick does not write the task-completion
log. Turn it on only after `enabled` is already true.

A task or event also needs its own `#remind` tag, or `remind` / `reminder` set to
`true`, `yes`, `y`, `1`, or `on`, before the tick *sends* it. The completion log does not
use that marker. It logs every task line, checked in Obsidian or marked Done in Liberado.
A line is a task when a task row in `liberado.db` stands for it, or when the Obsidian Tasks
global filter accepts it. The one-time import stores that row and then drops the `#task`
tag from the line, so the filter no longer sees such a line. A line that is neither is not
logged. Notes under dot directories, `.trash`, `00 - Meta`, `Legal`, and `proposals` are
not read.

The clock on a logged row is one of three precisions:

- `tap` — you pressed Done in Liberado. The time is that press, to the second. A stored life
  task is completed in `liberado.db`: the task row and a `task_events` completion. That press
  does not edit the note and does not write this log. For a one-off line with no stored task,
  Done checks the box and appends ` ✅ YYYY-MM-DD` for that press's local date, after
  the other task fields and before a trailing `^block-id`. A line that already has ✅ is not
  stamped again. The next tick writes the row, copying the Done time when that outbox row
  was resolved in the last 15 minutes, and stores the written ✅ date on that same row. For
  a line that contains 🔁 and has no stored task, Done does not check the box and does not
  add ✅. It writes the row immediately and leaves the vault line open, so the series does
  not end. The next tick does not write a second row for that press.
- `tick` — the box was checked in Obsidian (or another editor) and the minute tick saw the
  file change. The time is the detection time. That is about a minute after the file lands,
  plus Syncthing lag: seconds when both devices are online, hours when the phone was offline.
- `date` — the checked line has a ✅ date earlier than the detection's local date, and this
  identity had no closed line in the previous snapshot. The row stores local noon of that
  date. The day is the done date. The clock is not a real time. A habit that already has
  older checked copies in the snapshot stays `tick`, so an old ✅ cannot move the new row.

Nothing deletes completion rows. Unchecking a task sets `voided_at` on the newest live row.
`Outbox::prune` does not touch the log. A repeated Done on the same outbox row does not
insert a second row.

The log stays empty until the flag has been on for a baseline tick. The first time a note
is seen, the tick stores counts and writes no rows. A checkoff made while the daemon was
down is logged on the next tick, because the stored snapshot still shows the open line.
A checkoff made while `completions` was false is not backfilled: that tick stored nothing,
so the first enabled tick only records the baseline. A restart with no file change adds
nothing.

Read the rows with `GET /api/completions`. See `docs/spec/reference/api.md`.

A task or event also needs its own `#remind` tag, or `remind` / `reminder` set to
`true`, `yes`, `y`, `1`, or `on`. The rightmost marker wins. The tick matches a clock
time in `topology.timezone`. A date with no time stays on `task-ping`. A habit such as
tuesday-trash can retire once the vault task carries `#remind`.
Task reminders use the same TurboVault `parse_tasks` path as `task-ping`, and the same rule
decides what is a task: a task row in `liberado.db` stands for the line, or the Obsidian
Tasks global filter accepts it. A remind-marked line that is neither does not fire.

`[reminders]` in `tuning.toml` controls the outbox worker: `once_within` (default `6h`) for cron
catch-up on mechanical jobs, `max_attempts`, `max_catchup_per_boot`, and `channels.telegram.mode`
(`fallback` | `always` | `off`, default `fallback`). Web Push is preferred when VAPID keys and at
least one subscription exist at enqueue time.

The vault is the list. Add a task by writing an Obsidian Tasks line in a note:

```markdown
- [ ] Call the clinic 📅 2026-09-28 14:00
- [ ] Pay the bill ⏳ 2026-09-28 🔁 every month
- [x] Already done 📅 2026-09-01
- [-] Cancelled 📅 2026-09-01
```

A weekly review or evening debrief often pastes that same open line, with a
`*(path)*` or `[[path]]` back to the original note. `task-ping` follows the
Obsidian Tasks global filter from
`.obsidian/plugins/obsidian-tasks-plugin/data.json` through TurboVault parsing.
With the common `globalFilter = "#task"` setup, only the one tagged source task
is listed; copied lines without `#task` are ignored. If `data.json` is missing
or unreadable, no global filter is applied.

Add an event as a Full Calendar note, or as a titled note under `calendar/`:

```markdown
---
title: Dentist
date: 2026-09-28
allDay: false
startTime: 09:00
endTime: 10:00
---
```

```markdown
---
title: Standup
type: recurring
daysOfWeek: [M, T, W, R, F]
startTime: 09:00
endTime: 09:15
startRecur: 2026-09-01
---
```

`cron_expr` is UTC. The dates above are compared to `topology.timezone` (default
`America/Chicago`). Example: 06:50 CDT is 11:50 UTC, which is `0 50 11 * * * *`. When the
clock is CST (UTC-6), that same wall time is 12:50 UTC. Re-check the offset when DST flips.

Folders the walker skips: `.git`, `.obsidian`, `.trash`, `00 - Meta`, `Legal`, `proposals`.
A journal note that only has `date:` is not an event.

To dogfood on a daemon that already has the reminder bot: put the notes in the vault, add
the schedules to the host `topology.toml` (the copy in `deploy/homelab/config/` is the
review mirror), then `docker compose up -d --force-recreate`. Open the reminder bot once
with `/start` if Telegram says the chat was not found. Edit the markdown to change what
the next ping says. An agent does the same edit through TurboVault. There is no separate
notification database.

### Turn budgets — `topology.toml`

```toml
direct_max_turns = 8             # short adaptive ExecuteDirect work (default 4)
subagent_max_turns = 20          # normal acting subagents (default 8)
research_max_turns = 30          # read-only research/review work (default 30)

[main_agent]
max_turns = 12                   # face-agent tool work per user message (default 8)
```

The dispatcher chooses the execution path. These deployment ceilings prevent that routing choice
from deciding whether real work can finish. When the main agent reaches its ceiling, Liberado
withdraws its tools and grants one final response-only turn, so the user gets an honest status
instead of a bare budget error.

A `[[session_profiles]]` row may set `max_turns`. Chat sessions on that profile use it instead of
`[main_agent] max_turns`. Omit the key and the face ceiling stays. `0` is rejected at load. The
key does not change the direct, subagent, or research ceilings, and it does not change a goal's
own `max_turns`.

```toml
[[session_profiles]]
name = "budget-bot"
max_turns = 18
```

### Coding repository context — `tuning.toml`

```toml
[coder.repo_map]
enabled = true
task_aware = false
max_map_tokens = 1024
min_source_files = 20
```

The global symbol map is on by default. `task_aware` is a separate, default-off experiment. When
enabled, the headless coding runner extracts bounded terms from the task, keeps exact source hits
inside the 500-file parse budget, boosts files that define matching symbols, and renders a small
`Task evidence` block before the global PageRank map. The selected paths and definitions are thus
visible in the ordinary coding trace. It does not fetch external documentation or add a model call.

Changing these values does not require a rebuild. The next coding run reads them from
`tuning.toml`. ACP and session-pack entry points do not yet generate a repo map; this toggle is for
the headless runner used by the current harness comparison.

A daemon built **with** the `coding` feature still fail-fasts on an invalid `[coder]` table:
startup stops, and the error names the bad setting. A daemon built **without** the feature does
not parse `[coder]`. Boot succeeds. If any of these are set, it logs one warning that names
`coding`: a non-empty `[coder]` table, a session profile with `domain = "coding"`, an enabled
`[[projects]]` row, or `shepherd.review.enabled`. An empty `[coder]` header (comments only, as in
the example file) does not warn. `liberado coder` and `liberado shepherd` on that binary exit
non-zero and print `built without the `coding` feature`.

### Per-dispatch coding write scope

`write_scope` is task data, not a persistent tuning default. A human or dispatcher can put it in a
normal coding goal payload when the change boundary is known:

```json
{
  "write_scope": {
    "allow_globs": [
      "crates/acp-bridge/src/main.rs",
      "docs/future-work/paseo-liberado-integration-roadmap.md"
    ],
    "deny_globs": ["docs/future-work/**"]
  }
}
```

Patterns are an exact workspace-relative path, a directory prefix ending in `/**`, or `**`. An
empty scope changes nothing. A non-empty `allow_globs` list is a complete allowlist: only matches
can change, and a matching allow rule wins over `deny_globs`. Without an allowlist, `deny_globs`
is a blacklist. The scope cannot bypass the permanent `.git/**`, `target/**`, or
`node_modules/**` protections, and plan/explore modes stay stricter.

### Report delivery — `topology.toml`

```toml
[report_sink]
mcp = "turbovault"
tool = "write_note"
path_arg = "path"
content_arg = "content"
```

Omit the section entirely and vault delivery is unavailable — every report is summarized by the face
agent instead. Boot-validated: a sink naming a missing, disabled, read-only, or non-writing tool
refuses to start.

### WebUI composer — `topology.toml`

```toml
[webui]
enter_key = "send"      # send | newline
```

What the Enter key does in the browser chat composer.

| value | Enter | how you send |
|---|---|---|
| `"send"` (default) | sends the message | Enter; Shift+Enter for a newline |
| `"newline"` | inserts a newline | the Send button, or Ctrl/Cmd+Enter |

Exactly one of the two, never both — the setting exists because Enter was doing both on mobile. In
`"newline"` mode nothing reachable by a single keypress can send, which is usually what you want on a
phone, where Enter is the easiest key to hit and a mis-send cannot be taken back.

Presentation only: it grants no authority and changes nothing about what an agent may do, which is
why it sits at the top level rather than under `[main_agent]`. The WebUI reads it from
`GET /api/status`; a daemon that does not report it is treated as `"send"`.

**Takes a daemon restart, then a page reload — both.** Config is read at boot, so editing this file
alone changes nothing: `/api/status` keeps reporting the old value until the container is recreated
(verified 2026-08-01, where it did exactly that). The browser then needs a reload to pick the new
value up. It is not baked into the wasm bundle, so no rebuild or redeploy of the WebUI is involved.

`enterkeyhint` on the composer follows this setting, so a phone keyboard's action key changes with
it — a return arrow in `"newline"`, a send glyph in `"send"`.

### MCPs — `topology.toml`

```toml
[[mcps]]
name = "liberado-spider-mcp"
consequence = "read_only"        # read_only | reversible | irreversible | external
transport = { kind = "http", url = "http://…" }
writes_vault = false             # or declare zone_from_arg + write_tools
```

`consequence` is the safety rating and drives the gate — see §4. A non-`read_only` MCP must say where
its writes land or explicitly say it makes none; the daemon refuses to boot otherwise.

### Who may do what — `policy.toml`

```toml
[[zones]]
zone = "Learning"
write_class = "agent_writable"   # human_only | agent_writable | proposal_only | shared

[[grants]]
component = "dispatcher"         # main-agent | dispatcher | life | coding
capabilities = [
    { Read  = { Vault = "Learning" } },
    { Write = { Vault = "Learning" } },
    { ExecuteMcp = "turbovault" },
    "AskHuman",                  # may this actor ask a person? crons must NOT have this
]
```

An **undeclared zone defaults to `proposal_only`** — a write there raises an approval request rather
than failing. That is the fail-safe, and the usual cause of "why is it asking me?".

**Debug an authority refusal without guessing:**

```bash
ssh <box> 'docker exec -e LIBERADO_CONFIG_DIR=/config liberado \
    liberado config explain dispatcher turbovault:write_note Learning/x.md'
```

It prints every guard's verdict and the config edit that would fix each failure.

### Zones on a **non-vault** CRUD surface — `topology.toml`

Zones are not vault-specific, and the policy layer never was: `Policy::write_class` keys on the zone
*name*, with no idea what a vault is. What differs per MCP is only **how a call's zone is worked
out**, and there are two declaration styles:

```toml
# Path-addressed — the zone is the leading path segment of an argument. Use when one tool can
# land in different zones depending on the call. This is TurboVault.
#
# Every tool on a path-addressed MCP must be classified in ONE of three lists. Undeclared
# tools fail closed at the runtime (RiskGatedToolRuntime) — the runtime refuses the call and
# names the lists the operator must add the tool to, rather than silently waving it through
# like the 2026-10-11 F1 hole (`01M3ZB89WK54HGNG6ATJ9FPJMX`) did for undeclared `edit_note`.
[[mcps]]
name = "turbovault"
zone_from_arg = "path"           # write_note(path="tasks/x.md") -> zone `tasks`
write_tools = [
    "write_note", "edit_note", "delete_note", "move_note", "move_file",
    "update_frontmatter", "manage_tags", "create_from_template",
    "tasks_complete", "tasks_update", "tasks_delete",
    "generate_index", "append_log_entry", "visualize",
]
read_tools = [
    "read_note", "search", "advanced_search", "get_backlinks", ...
]
vault_wide_writes = [
    "begin_fanout", "commit_fanout", "abandon_fanout",
    "set_active_vault", "vector_reindex",
]

# Fixed-zone — the zone follows from the tool name alone. No paths involved. Use this for any
# other CRUD surface: a billing API, a database, a device.
[[mcps]]
name = "stripe"
default_zone = "finance"         # every tool here writes to `finance` unless overridden

[[mcps.tools]]
name = "get_balance"             # `zone` omitted = explicitly NOT a zone write (the one read
                                 # tool in an otherwise all-write MCP)
```

A non-`read_only` MCP must declare **one of three** things — `default_zone`, `zone_from_arg` +
`write_tools`, or `writes_vault = false` — and the daemon refuses to boot otherwise. That is F1: zone
declaration used to be opt-in, nobody opted in, and both the capability guard and the write-class
guard sat permanently inert. A guard that is off by default is not a guard.

Both styles feed the same guards — capability check, write class, proposal downgrade — so a new
surface inherits the whole model by declaring one of them. Zones you never list in `policy.toml`
default to `proposal_only`, so a surface added before its policy is written asks before it acts.

**Path-addressed MCPs: classification is exhaustive.** The three lists (`write_tools`,
`read_tools`, `vault_wide_writes`) are mutually exclusive — config validation refuses to
boot if a tool is named in two of them, because the runtime dispatches in the fixed order
vault_wide > read > write and the operator's intent is otherwise silently demoted. A
tool in **none** of the three is `Undeterminable("undeclared tool 'X' on 'MCP' ...")`
at the runtime and is refused with a hint naming the lists — this is the F1 fix; the
worst case is a refused call with an actionable message rather than a silent write.

**A write whose zone cannot be determined is refused, not ignored.** A path-addressed tool called
with no path is `Undeterminable` and fails closed; that is deliberate, and it is the property that
keeps a new surface from quietly escaping the model.

**Name your zones distinctly.** `Zone` carries a `Vault`/`Named` variant, but a zone's identity is
its **name** — `Zone::vault("finance")` and `Zone::named("finance")` are the same zone, because
`policy.toml` has only ever keyed on the name. If a vault folder `finance/` and an external billing
system must be different authorities, give them different names.

**Vault-wide mutators need the explicit marker grant, not *any* Write.** A
vault-wide tool (`begin_fanout`, `commit_fanout`, `abandon_fanout`, `set_active_vault`,
`vector_reindex`, ...) doesn't target a single zone, so the per-zone
`Write(Vault("<zone>"))` check doesn't apply. Instead the runtime gate requires the
**explicit** vault-wide marker grant `Capability::Write(Zone::vault("vault-wide-any"))`,
checked via `CapabilitySet::holds_vault_wide_grant`. The same capability is what the
four-button permission card applies when the human picks Once / "Until restart, all chats" /
Everywhere.
`Write(<zone>)` for some specific zone is **not** enough: a session that holds
`Write(Tasks)` can rearrange Tasks, but cannot pick the active vault for the whole
process or rebuild the index, because those affect every concurrent session. The
explicit marker is a deliberate opt-in.

**Multi-path writers declare per-tool path-arg maps.** Tools whose path args differ
from the descriptor's `zone_from_arg` (or that carry more than one) declare a
`write_path_args` map keyed by tool name, value the list of arg names whose leading
path segments name zones. For example, `move_note(from, to)` declares
`move_note = ["from", "to"]` — the runtime resolves each arg to its zone and requires
`Write(Vault(<zone>))` for **every** one. A mixed-zones move (source in grant,
destination out) raises a permission request naming the missing destination; both
zones in grant, the call runs. The optional `directory` arg of `append_log_entry` is
treated as `Undeterminable` when absent — operators must classify the no-path case
explicitly rather than silently defaulting it to one zone.

### Behaviour thresholds — `tuning.toml`

All optional, all defaulted. The ones worth knowing:

| Section | Field | What it does |
|---|---|---|
| `dispatch` | `clarify_threshold_write` | confidence floor below which an action becomes a Clarify |
| | `max_concurrent_subagents` | parallel dispatch fan-out cap |
| | `narrow_direct_tools` | whether `relevant_mcps` narrows the executor's tool catalog |
| | `guidance_match_floor` | how confident procedural memory must be to short-circuit routing |
| | `detach_soft_timeout_secs` | when an awaited dispatch is promoted to background |
| `concurrency` | `max_reaction_depth` | stops runaway reaction cascades |
| | `window_secs`, `retry_max` | loop-breaking window and retry cap |
| `context` | `max_goals`, `max_decisions`, `decision_recency_days` | how much context the agent is given |
| `mcp_pooling` | `enabled`, `idle_ttl_secs`, `max_in_flight_per_name`, `connect_wait_secs` | MCP connection pool |
| `cron_delivery` | `quiet_delay_secs`, `deliver_by_secs` | holds a brief until you are between messages |
| `telegram_approvals` | `getupdate_timeout_secs`, `poll_retry_backoff_secs` | long-poll behaviour |
| `proposals` | `reap_interval_secs` | how often expired proposals are swept |
| `capture` | `inbox_path`, `capture_paths`, `ready_flag`, `hold_flag`, settle windows, ignore globs | inbox capture + watcher scope (F12) |
| `chat` | `agent_profiles` | named session profiles that classify a conversation as `SurfaceMode::Agent` on the chat-surface shelf (CAS1). Default set: `coding`, `life`, `researcher`, `operator` — deployments extend or shrink. `chat-default` is the Chat-shelf hat (CAS3) and is **not** in this set. The same set drives the `ChatSessions` create-time stamp, the `SessionStore` chat-lens projection on every read, the `GET /api/profiles` `agent_eligible` field, and the privileged face `create_agent` tool. WebUI Agents **+** opens the Agent Creator session (§6e of [`chat-agent-surface-mode.md`](../architecture/chat-agent-surface-mode.md)) rather than a profile picker. History search (`chat-search`) is a commented opt-in on the `main-agent` grant in `config.example/policy.toml`, not a tuning knob. See [`chat-agent-surface-mode.md`](../architecture/chat-agent-surface-mode.md) §6c / §6d. |
| `agent_workspace` | `max_bytes`, `root` | Private file directory for one agent. The default cap is 1 GiB (`1073741824` bytes). Each file, directory, and symlink costs 4096 bytes plus the file's length. Writes and downloads that would pass the cap are refused. `0` refuses every write and download, including an empty file. An empty `root` uses `<data_dir>/agent-workspaces`. Each agent gets its own directory. There is no shared scratch directory. Agents share through a channel or a local git repository. A `[[session_profiles]]` row may set `workspace = false` to leave the five file tools off that profile's turns. See [`config-spec.md`](../config-spec.md). |
| `maintenance` | git commit + maintenance schedules, `prune_requires_proposal` | vault housekeeping |
| `coder.workspace` | `shared_target_dir`, `managed_target_root`, `warmup`, `warmup_timeout_secs` | ordinary Cargo cache reuse; see [`cargo-targets.md`](cargo-targets.md) |

---

### Unattended coding runs — environment

Three knobs on the headless/agent path live in the environment rather than a TOML file, because
their natural scope is "this whole runner invocation" rather than "this deployment".

| Variable | Default | What it does |
|---|---|---|
| `LIBERADO_CODER_PUSH` | unset (off) | `1`/`true` makes `liberado-coder-run` **push** the branch it commits after a run. It always commits locally — that is what makes a run's output survive the workspace being deleted — but publishing to a shared remote is outward-facing, so it stays a deliberate choice. |
| `LIBERADO_CODER_VERIFY_CMD` | unset | Replaces the default `cargo check --workspace --all-targets` acceptance verifier for a non-Rust stack. The non-empty-diff verifier always runs regardless. |
| `SHEPHERD_PROFILE` | `coding-unattended` | Which session profile `liberado shepherd` starts goals under. It must name a profile whose grant **omits `AskHuman`**, or every goal parks on an intake question with nobody to answer it. |

`liberado shepherd` can instead select a typed `[[shepherd.projects]]` entry with
`--project <name>`. The entry controls the GitHub repository, selected check names, daemon coding
project/profile, and retry/review limits. A configured check that GitHub does not report keeps the
PR waiting; this prevents a renamed check or typo from being treated as success. `liberado shepherd
config check --project <name>` prints the resolved policy before any forge mutation or goal start.

Daemon-native PR review is opt-in on the same project row. `[shepherd.review]` defaults to
`enabled = false` and, when enabled, may only `delivery = "poll"` with bounded `poll_seconds`,
`max_pages`, and `page_size`. Its `harness_order` must contain unique, nonempty worker IDs. It is
required and nonempty when review is enabled for a project whose controller is
`liberado-shepherd`. `[[shepherd.auth]]` names a token by environment reference (`token_ref`,
optional `webhook_secret_ref`); literal secrets are rejected. Each writer project's auth row must
also set a nonempty `expected_login` when review is enabled. The loader rejects unknown fields in
both `[shepherd.review]` and `[[shepherd.auth]]`.

For an eligible same-repository PR, shepherd fetches GitHub's exact `refs/pull/<number>/head` and
the configured `base_branch` into private refs below `refs/liberado/reviews/`. It verifies that the
fetched head matches the SHA admitted by the observer before it creates a detached worktree. The
PR branch does not need to exist in the local checkout. The configured token authenticates this
fetch but is removed from the Codex environment. Fork-head PRs remain ineligible.

A project with `controller = "liberado-shepherd"` must set `cold_reviews = 0`, nonempty
`check_names`, `review_profile`, `gate = "ready_and_green_tip"`, and a declared `auth` name.
Repository identity stays in that deployment row; the source tree has no default owner/repository
URL. Shadow
observation (`controller` other than `liberado-shepherd`) records ledger facts and does not claim
the controller lease. `liberado shepherd review --project <name> --pr <n> --sha <full-sha> --dry-run`
uses the same SHA-exact eligibility as the daemon observer and writes nothing.

OpenCode is the explicit `open_code` harness after Codex in `harness_order`. A typed Codex
`exhausted` or `rate_limited` result may start one OpenCode attempt for the same review command.
Forrest named the production pin `openrouter/deepseek/deepseek-v4-flash` with
`pricing_policy = "named"`. Keep `permission_mode = "deny_writes"`. Do not map OpenCode to an
OpenAI-compatible or free-router worker. A Codex failure, stale result, or malformed result does
not start OpenCode. OpenCode is not asked to emit Liberado schema JSON; native assistant text
becomes the published summary.

`cursor-local` (`kind = "cursor_local"`) and `grok-build` (`kind = "grok_build"`) are the same
kind of adapter: enable the row and put its id in `harness_order` to use it first or as a later
fallback. Cursor uses local `agent --mode ask --print` (no `--force`). Grok uses
`--permission-mode plan --single` (no `--always-approve`). Native stdout becomes the summary.

The shepherd compares GitHub check/job conclusions. Local commands and their normal successful
exit code (`0`) remain under `[projects.preflight]`; do not duplicate CI commands in the shepherd.

Without a configured project, it reads `SHEPHERD_MAX_KICKBACKS` (2), `SHEPHERD_COLD_REVIEWS` (2),
`SHEPHERD_MAX_CONCURRENT` (2), `SHEPHERD_POLL_SECONDS` (120), `SHEPHERD_BASE` (`main`),
`SHEPHERD_PROJECT` (`liberado`), and `LIBERADO_SERVER` (`http://localhost:4201`).

When the daemon has `[api]` credentials configured, set `LIBERADO_API_TOKEN` to a
`[[api.clients]]` token. Shepherd sends it as `Authorization: Bearer` on daemon goal calls.
GitHub reads and labels stay on `gh`.

## 3. Reading what the daemon decided

Config tells it what to do; these tell you what it did.

```bash
# which guard blocked something, and what would have allowed it
docker logs liberado 2>&1 | grep -aE "guard=|authority decision"

# routing: depth, budget, delivery, salvage
docker logs liberado 2>&1 | grep -a "dispatching subagent"

# delivery outcome, and the reason if it downgraded
docker logs liberado 2>&1 | grep -aE "delivered report to vault|delivery downgraded"

# classifier failures — includes finish_reason, token count, and the failing bytes
docker logs liberado 2>&1 | grep -a "did not decode"
```

Latency and token usage (including cache hit rate) are journaled to
`<data-dir>/latency/*.jsonl`; `liberado-cost latency` summarizes per-role p50/p95.

**Which compaction thresholds actually loaded**, at boot:

```bash
docker logs liberado 2>&1 | grep -a "automatic context compaction"
# chat: automatic context compaction enabled (per-conversation model triggers)
#   face_model=… trigger_tokens=48000 models_with_triggers=1 trigger_pct=0.75 keep_recent_turns=3
```

`models_with_triggers` counts declared `[[models]]` plus the live face slug. **A value of `1` means
you have no `[[models]]` entries at all** — the face slug alone was registered, and every
conversation is on the 48k fallback. Also worth grepping: `has no matching [[models]] entry`, warned
when models *are* declared but the face slug does not match one exactly.

**Token cost**, priced at read time from the journal:

```bash
liberado-cost --data-dir <data-dir> --topology <path/to/topology.toml>
```

`--prices` is an alias for `--topology` and lets you keep rates in a standalone file: every
top-level topology key defaults, so a file containing nothing but `[[models]]` entries is accepted.
The *entries themselves* are not lenient — a model missing `tier` (or any of the five required
fields) is a hard parse error, in a rates-only file exactly as in the real topology.

Two read-only analysis tools sit beside it, both reading records the daemon already writes — no
inference, no extra instrumentation:

```bash
# What does delegating cost the turns that follow it?
liberado-cost delegation-cost  [--data-dir PATH] [--json]
# Which delegated answers did the model mostly write itself? (provenance, not quality)
liberado-cost provenance-ratio [--data-dir PATH] [--threshold RATIO] [--json]
```

Both were `cargo run --example` until they earned a place on the CLI (D1). `--data-dir`, `--json`,
`--topology` and `--prices` are global, so they read the same before a subcommand as after one, and
the bare `liberado-cost …` form still runs the cost report.

`provenance-ratio` compares what the face agent *received* from a delegation against what it then
*wrote*. It flags rather than judges — a short lookup expanded into a readable sentence is fine — but
it independently ranked the known [seam bug](../../future-work/archive/delegated-work-is-discarded-at-the-seam.md)
first at 29x against a median of 0.9x. Why this rather than an eval harness:
[`evals_implementation.md`](../../future-work/research/evals_implementation.md).

Money is never written to the journal — only tokens are. Rates come from `[[models]]` at query time,
so repricing history is a config edit, not a migration. A model with no usable rate is listed under
*"models with no usable rate (tokens known, cost unknown — never 0.0)"* and counted in each row's
`unpriced` column, rather than folded into the total as free. Calls made outside any correlation
scope land in the
`(unattributed)` bucket; the journal is append-only, so fixing an attribution gap stops the bucket
growing but does not retroactively empty it.

---

## 4. What is compiled in, and why

These are **not** config fields. Changing one is a code edit plus a rebuild. Each is deliberate.

| Constant | Value | Why not config |
|---|---|---|
| `CONSEQUENCE_GATE` | `Irreversible` | The safety threshold itself. Two independent guards read it; making it operator-editable makes "how dangerous is too dangerous" a runtime accident |
| `DEFAULT_MAX_TURNS` | 8 | Fallback face and normal-subagent budget when topology does not override it |
| `DIRECT_MAX_TURNS` | 4 | Fallback `ExecuteDirect` budget when topology does not override it |
| `WRAP_UP_TURNS` | 3 | Reserve for filing partial work at budget exhaustion |
| `DOOM_LOOP_THRESHOLD` | 3 | Repeats before the loop guard fires |
| `ARG_SIMILARITY_THRESHOLD` | 0.2 | Near-duplicate argument detection (semantic profile only) |
| `DOOM_LOOP_RECOVERY_BONUS_TURNS` | 2 | Extra turns granted after a loop-break nudge |
| `INSTRUCTION_SCAN_LIMIT` | 600 | How much of a goal the magnitude heuristic reads. A tunable value here is a tunable safety guard |
| `MIN_DELIVERED_DOCUMENT_BYTES` | 400 | Floor for "this is a document, not a status line" |
| `DECODE_RETRIES` | 1 | Retries on undecodable classifier output |

**If you find yourself wanting to change one of these from config, that is a signal worth taking
seriously** — either the default is wrong for everyone (change the constant), or the knob genuinely
belongs to the deployment (promote it, as `research_max_turns` was). Do not add a config field for a
safety threshold without deciding, explicitly, that operators may lower it.

---

## 5. Fast answers to likely questions

**"Why is it asking me for approval?"** → `config explain` on the write. Usual causes: undeclared
zone (defaults `proposal_only`), missing `Write` grant, or an MCP rated `irreversible`/`external`.

**"Why did the cron fail with 'blocked'?"** → An unattended actor holds no `AskHuman`, so a Clarify
becomes `Unattended` rather than a question nobody can answer. The message names what to fix, and the
classifier's own question is preserved ahead of it. Grep `guard=ask_human_capability`.

**"Why did my research report go to chat instead of the vault?"** → `grep "delivery downgraded"`; the
`reason=` field says which of the six checks failed.

**"Why is it only getting 8 turns?"** → The dispatcher chose `depth = normal`. Depth is per-dispatch
and declared, not inferred from which MCPs are in scope.

**"I changed config and nothing happened."** → Deploy ships code, not config. Recreate the
container, then confirm with `config check` **in the container**.

**"Why does the cost report say everything is unpriced?"** → No `[[models]]` entry carries
`input`/`output` rates for those slugs. The report is telling the truth: it will not invent a rate,
and an unpriced model is never counted as free. Declare the slugs with their real rates — config
only, no rebuild.

**"Why is compaction always firing at 48k no matter what I set `trigger_pct` to?"** → `trigger_pct`
is a fraction of `context_window`, and `context_window` only exists on a `[[models]]` entry. With no
declared model there is nothing to take a percentage *of*, so resolution falls to the hard 48k
(row 5 above). Either declare the model with its window, or set an absolute `trigger_tokens`.

**"I set `[roles.main_agent].model` — why isn't it priced / windowed?"** → `[roles.*]` and
`[[models]]` are different tables. The role override picks the slug to call; the catalog entry is
what the daemon knows about it. Pointing a role at a slug does not declare it. The two must name the
slug **identically** — matching is exact, not fuzzy.

**"How are safe defaults and missing gates verified?"** → Optional gates across `policy.toml`,
`topology.toml`, and `tuning.toml` follow fail-closed defaults (`proposal_only` for unzoned writes,
empty capability grants for unlisted actors, and refuse-by-default for unknown projects). These are
mechanically verified against real file loading and provenance arrival in `safe_default_arrival_tests.rs`.
