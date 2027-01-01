# config-spec.md

This path remains because `docs-audit.toml` names it in the configuration-contract impact rule.

Topology definitions live under `crates/config-loader/src/model/topology.rs` and its sibling modules
(`topology_providers.rs`, `topology_compaction.rs`, `topology_profiles.rs`, `topology_mcps.rs`).

Reminder delivery settings live under `[reminders]` in `tuning.toml`. The only configurable
channel block is `[reminders.channels.telegram]`; Web Push uses the VAPID environment variables.

The parity ledger is in [ROADMAP.md](../../ROADMAP.md).
Agent rules are in AGENTS.md, GOALS.md, PRINCIPLES.md, and GRIPES.md at the repository root.

## Inference providers

`[[topology.providers]]` declares each inference backend. `topology.provider` selects the
default entry by name.

Every provider entry has a `kind` field. The default is `"openai-compat"`.

### `kind = "openai-compat"`

This kind builds the generic OpenAI-compatible client. It requires non-empty `base_url` and
`api_key_env` fields.

```toml
[[providers]]
name = "openrouter"
kind = "openai-compat"
base_url = "https://openrouter.ai/api/v1"
default_model = "openai/gpt-4o-mini"
api_key_env = "OPENROUTER_API_KEY"
```

This kind can declare a cross-provider fallback. The fallback target must also be an
`"openai-compat"` provider.

### `kind = "free-router"`

This kind builds the in-process free-model router. The router uses its own free-provider
environment keys, such as `OPENROUTER_API_KEY` or `GROQ_API_KEY`. It needs no sidecar process,
`base_url`, or `api_key_env`.

```toml
[[providers]]
name = "free-coding"
kind = "free-router"
default_model = "auto"
```

`default_model = "auto"` selects the best-ranked free model. A free-router provider cannot
declare a `fallback`; its ranked walk already fails over across free candidates. Role model
slugs are ignored for this kind. Role temperature and reasoning settings still apply; the
OpenRouter-style `reasoning` object is sent only to adapters that accept it, while direct
OpenAI-compatible vendors omit that field.

Set `topology.provider = "free-coding"` to switch the default backend. Change the value back to
the paid provider name to switch back. No rebuild is needed.

## Agent task tools

Tasks and habits live in SQLite (`liberado.db`). Liberado agents list and edit them with the
`liberado-life` MCP tools. Register that MCP in `topology.toml`. The daemon MCP pool connects
`topology.mcps` only. HTTP `/mcp/life` stays available for outside clients.

A whole-server grant `{ ExecuteMcp = "turbovault" }` offers every tool the vault server
advertises, including `tasks_*`. Those tools read and write Markdown checkbox lines. Liberado
agent grants name the turbovault tools they need and omit every `tasks_*` name. Vault `search`
and `read_note` stay available. Leftover checkbox lines in notes are not the task record.

`crates/config-loader/tests/sqlite_task_tools.rs` fails when a committed agent grant or session
profile offers a turbovault `tasks_*` tool, and when `main-agent`, `dispatcher`, or `life` lacks
the life task tools.

## Direct chat loop and tool surfacing

`[main_agent]` defaults to `delegation_mode = false`. Direct chat runs in one loop with
pre-turn tool and skill surfacing (`[main_agent.tool_surfacing]`) instead of 3-hop delegation.
Installs upgrading from `delegation_mode = true` should copy specialist MCP grants from
`dispatcher` to `main-agent` in `policy.toml` (the server logs a startup warning listing any
`dispatcher`-only MCP grants that are not yet granted to `main-agent`).

```toml
[main_agent]
delegation_mode = false

[main_agent.tool_surfacing]
enabled = true
provider = "local"             # zero-egress default; set "gemini_decisions" to opt in
model = "gemini-decision-2"
api_key_env = "GEMINI_API_KEY"
threshold = 0.45
max_tools = 12
max_skills = 3
timeout_ms = 2000
```

By default `provider = "local"` uses deterministic local keyword scoring with zero external
network egress. Setting `provider = "gemini_decisions"` explicitly opts in to sending the user
message, recent conversation context, and granted tool/skill descriptions to
`https://generativelanguage.googleapis.com/v1beta/decisions` using `api_key_env` (falling back
to local keyword scoring if the key is absent or the endpoint errors). Personal skills are loaded
from `skills/personal/` (working directory or beside the installed binary), `<config_dir>/skills/`,
`skills_dirs`, and `<vault>/skills/`. Surfacing only narrows within the session grant;
`tool_search` and `load_skill` remain available to activate remaining granted tools on demand.

## Monthly API spend limits (`[[spend_limits]]`)

Optional `[[spend_limits]]` entries in `topology.toml` enforce local monthly USD hard cutoffs per
provider bucket (persisted to `<data_dir>/spend/events.jsonl` across restarts and reset at `00:00`
in `[topology].timezone` on `reset_day`):

```toml
[[spend_limits]]
provider = "gemini"
monthly_limit_usd = 9.50
reset_day = 25               # 1..=31 (clamped to shorter months)
safety_multiplier = 1.0      # optional conservative multiplier (>= 1.0)
```

A `"gemini"` bucket is shared across all Gemini call sites: any `[[providers]]` entry targeting
`generativelanguage.googleapis.com` or `GEMINI_API_KEY`, `[main_agent.tool_surfacing]` using
`provider = "gemini_decisions"`, and `free-router`'s `gemini` adapter. Built-in Gemini token rates
match `https://aistudio.google.com/docs/pricing`, and any `[[models]]` `prices` entry overrides
them. Once spend reaches `monthly_limit_usd`, outbound LLM calls fail fast before hitting the
endpoint, `gemini_decisions` falls back cleanly to local keyword surfacing, and `free-router` skips
`gemini/*` candidates. Live cycle status is exposed at `GET /api/spend`.

## Reminder quiet hours (`[reminders]`)

Optional `quiet_start` and `quiet_end` fields (`HH:MM` 24-hour clock in `[topology].timezone`)
in `tuning.toml` pause outbox reminder delivery during quiet hours without dropping queued rows:

```toml
[reminders]
quiet_start = "22:00"
quiet_end = "07:00"
```

Both fields must be set together and differ. Standalone reminders, habit reminders, and vault task
reminders carry actionable Web Push tray buttons (`done`, `snooze`, `tomorrow`), and the WebUI
exposes `POST /api/life/shrink`, `POST /api/voice/transcribe` (metered under the `"gemini"` spend
bucket), and `POST /api/voice/brain-dump` (with `from_daily_note` / `extract_only` and deterministic
idempotency keys).

## Low-cost utility role (`[roles.utility]`)

Brain-dump extraction (`POST /api/voice/brain-dump`) and micro-step breakdown (`POST /api/life/shrink`)
use `[roles.utility]` when configured and otherwise inherit the global `provider` without rerouting
text to external APIs. Point `[roles.utility]` at any declared `[[providers]]` profile (such as a
Gemini 2.5 Flash profile or an OpenRouter flash model under `$0.30/1M` output tokens); all calls go
through the standard provider spend guard and latency journal:

```toml
[roles.utility]
provider = "gemini"
model = "gemini-3.5-flash-lite"
reasoning = "off"
```

## Speech Mode (`[voice]`)

`[voice]` in `topology.toml` configures ordered local-first fallback chains for WebUI Speech Mode
(`POST /api/voice/transcribe`, `POST /api/voice/speak`, `GET /api/voice/status`, and
`POST /api/voice/fast-turn`). Each stage tries backends in order and falls through on connection
error, timeout, or non-2xx upstream status. When `[[voice.stt]]` is empty, `/api/voice/transcribe`
keeps the default Gemini audio fallback (`GEMINI_API_KEY`).

```toml
[voice]
default_voice = "af_heart"

[[voice.stt]]
name = "local-gpu"
kind = "openai"          # openai | gemini | openrouter
base_url = "http://192.168.0.94:8400/v1"
model = "parakeet-tdt-0.6b-v3"
timeout_secs = 8

[[voice.tts]]
name = "local-gpu"
kind = "openai"          # openai | gemini
base_url = "http://192.168.0.94:8400/v1"
model = "kokoro-v1"
voice = "af_heart"
timeout_secs = 12

[[voice.llm]]
name = "local-gpu"
base_url = "http://192.168.0.94:8400/v1"
model = "qwen3.5:9b"
timeout_secs = 20
```



