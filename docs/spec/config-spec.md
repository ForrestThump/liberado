# config-spec.md

This path remains because `docs-audit.toml` names it in the configuration-contract impact rule.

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

