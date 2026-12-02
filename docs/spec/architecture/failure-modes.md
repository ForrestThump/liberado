# How this system fails

**Status**: living. Distilled 2026-07-14 from twelve audits and findings in
[`../../future-work/archive/`](../../future-work/archive/), plus the live runs of 2026-07-13/14. Class 6 added
2026-07-26 from a dogfooding session that produced five instances of it in one sitting. Class 7
added 2026-08-09 after eight instances surfaced in one day of changing settings and checking whether
anything happened. Class 7b added 2026-08-11: the same class one level up, where the config file was
never loaded at all.

Twelve separate audits, spread over two weeks, kept finding **the same handful of bugs wearing
different clothes**. Reading all twelve teaches you the incidents. Reading this teaches you the pattern, which
is the part that will bite you again.

Every one of these shipped with a green test suite. Not one was found by reading the code.

---

## 1. The test was pointed at the wrong object

The single most expensive failure in this codebase, by a wide margin. The test passes. The test is
sincere. The test is testing something that isn't the thing.

| The test | What it exercised | What it was believed to cover |
|---|---|---|
| `ConversationStore` conformance suite | `JsonlStore` — which **nothing in production constructed** | the store chat actually uses |
| Coding-pack build tests | `ScriptedBackend` returning `Ok(Failed)` | a real backend, which fails with **`Err(NoChanges)`** |
| Zone-write-class tests | a grant with `ExecuteMcp` and **no `Write`** | that `Write` was enforced — it was never checked at all |
| The concurrency test | `#[tokio::test]` (single-threaded) + `join_all` (one task) | 50 concurrent appends. It ran them **strictly one at a time** |
| S7-c's "no false positives" test | scope lines containing **none of the domain's vocabulary** | that the linter doesn't cry wolf. It cried wolf on the first real contract |

Deleting `JsonlStore` and re-pointing its suite at `SessionStore` immediately exposed **two** live
defects the chat tests could never have found. The coding-pack double hid a seam that made the ask
unreachable from the case that most needed it. **Three separate defects, one root cause.**

**A4 (2026-07-23):** load-bearing `GoalSessionHub` behaviors (list, cancel, park→answer→resume,
durable rehydrate) are dualled against production `SessionStore` in
`crates/session-store/tests/hub_dual_store.rs` (plus the store-lens suite in `record_lens.rs`).
The in-memory `GoalSessionStore` remains for pack unit tests; it is no longer the *only* place
cancel/list/resume are proven. Tier-1 live conformance (`t1_conformance`) also drives the durable
store for HTTP-shaped goals paths — same doctrine, different surface.

> **The rule.** A test double that produces the shape you *expect* is worthless — it agrees with you.
> Ask: *what shape does reality actually produce?* If your double has never returned an `Err`, or
> never withheld a capability, or never used the words the domain is made of, it is decoration.
>
> **The check.** Before trusting a test, break the code it covers on purpose and watch it fail. If it
> doesn't fail, it never protected you. This is cheap and it has caught something every single time.
>
> **And do it mechanically.** `cargo mutants` breaks the code for you, one edit at a time, and reports
> which tests never noticed. It is the only tool that attacks this class directly, and it works:
>
> ```
> cargo mutants -p liberado-session --in-place --test-workspace=true
> ```
>
> First run against the session kernel (2026-07-14): **148 mutants, 66 caught, 39 missed** — 37% of
> the kernel's viable logic could be broken with no test noticing. Two of the misses were serious:
> `GoalSessionHub::cancel` could be replaced with a **no-op** and nothing failed (both surfaces offer a
> cancel button, and a cancel that silently does nothing is worse than no button — you believe the work
> stopped and walk away while it keeps running), and `list` could return an empty vec, which every
> session switcher reads.
>
> **Commit before running `--in-place`** — it edits your source and a crash leaves it mutated. (Ask me
> how I know.) `--test-workspace=true` matters too, or cross-crate tests are not credited and the miss
> count is pessimistic.

## 2. The guard that was off by default

A safety mechanism that is *opt-in* is a safety mechanism that is **off**, because the safe choice is
always more work and nobody takes it.

Zone declaration on an MCP was optional, and the model doc said so approvingly: *"zone-write-class
gating is opt-in per MCP, not a blanket restrictive default."* Consequence: **no MCP ever declared a
zone**, so `resolve_zone` returned `None` for every tool of every MCP, so *both* the zone-write-class
guard and the capability guard were **permanently inert**. A dispatch session granted `Read` and
explicitly denied `Write` wrote to the vault, live. Two layers of defence, both silently absent, for
months, looking exactly like protection.

> **The rule.** A guard's default must be *refuse*, and its absence must be *loud*. Declaring an MCP
> now means rating it, wiring it, **and saying what it touches** — and the daemon refuses to boot
> until you do (`config-loader/src/validation.rs`).
>
> **The smell.** Any sentence in a doc or comment that says a safety feature is "opt-in", "advisory",
> or "best-effort". Go and check whether anyone has opted in. Usually nobody has.

## 3. The narration outran the code

Comments, log lines, status strings and event messages that describe a system that does not exist.
These are worse than no message, because they *retire the worry*: a reader who sees
`retrying once with human guidance` stops asking whether it retried.

- `Progress { "retrying once with human guidance" }` — **followed by no retry.** The session failed
  and threw the answer away. Indistinguishable from working on every surface except the backend.
- `"goal session has already finished"` — returned for a **parked** session, the one thing it
  definitively has not done. The difference between *"start over"* and *"wait"*.
- A doc comment telling packs to check `Write(zone)` *"exactly as the MCP boundary does"* — **the MCP
  boundary did not do that.**
- `PROGRESS GUARD (fatal): … make the required edits or submit_report` — while **blocking both**
  `write_file` and `submit_report`. The model was ordered to act and denied every means of acting.
- `SessionStatus::Parked`'s doc claimed answering it "restarts the pack". Nothing consumed `Parked`.

> **The rule.** A message that asserts behaviour is a **claim**, and claims need the same scrutiny as
> code. When you change what a thing does, grep for what the system *says* about it.
>
> **The tell.** Narration written in the present tense about a future intention. If the code isn't
> there yet, the sentence must say so.

## 4. The machine check that could overrule the human

S7-c — the contract-coherence linter — shipped with three faults that compounded: it cried wolf
(§1), its redrafts spent the *human's* clarify budget, and on exhaustion it **failed the session**.
Net effect: a coding session died with `needs human review` **having never asked the human anything**.

The linter was wrong, and because it could terminate work by itself, "the linter is wrong" became
"the work is gone."

> **The rule.** An automated check may **defer to** a human. It may never **overrule** one. Its
> failure mode must be *"I could not decide, here is what I saw"* — never *"therefore this is over."*
> Machine checks catch what machines catch; the human is the backstop, and a backstop you can bypass
> is not one.

## 5. Write-only memory: the seam that only went one way

`PackContext` could `record_turn` but not read turns back. The store could `append_turn` but had no
`turns()`. Nobody noticed, because nothing had ever needed to *remember* — until resume did, and
then a session parked across a restart could only start over and ask you everything again.

Not a bug, exactly. An asymmetry nobody had reason to look at, which quietly bounded what the system
could ever do.

> **The smell.** An interface with a writer and no reader (or a reader and no writer). It usually
> means one direction was never imagined, not that it was rejected.

Related: the **path-traversal check that only went one way.** `Vault::to_relative` had correct
canonicalize+strip-prefix logic, but it was only called on watcher-delivered paths — not
tool-call-argument paths headed for `write`/`delete`/`move_note`. `Vault::write` passed a
tool-supplied `rel_path` straight to Turbovault with no `..`/absolute-path validation. The
`Vault::validate_rel_path` component-walk guard (2026-07-23) closed this by running before every
public entry point. The bug class: **a boundary that validates one entry path but not another** —
the code says "this is a secure boundary" and it's true for the path you looked at, but the other
path was never wired to the same check.

---

## 6. Two things that should agree, and nothing checks that they do

Five instances in a single session (2026-07-26), which is what earns this its own entry:

- **Config vs repo.** `deploy/homelab/config/topology.toml` is a *mirror*; the box's copy is a host
  mount that deploy (`setup.sh` / `just deploy-homelab`) never touches. A feature was added to the mirror, the deploy verified its build
  SHA and reported success, and the feature was inert. Indistinguishable from a bug.
- **Pool grant vs gate set.** The daemon logged `capability=Write(Vault("Learning"))` as present
  while refusing that exact write. `subagent_gate_capabilities` intersected the ceiling against a
  set built only from `ExecuteMcp`, silently dropping every zone capability. Months old.
- **Code vs its own prompt.** One commit moved delivery to gate on consequence *and* left a
  dispatcher prompt asserting that adding a vault MCP "DISABLES delivery entirely". Both written in
  the same commit; neither reconciled.
- **Build label vs build contents.** The image's SHA is stamped from a *build argument*, not derived
  from the compiled tree, so two concurrent deploys can produce an image labelled with one commit
  and built from another — and that stamp is the thing everyone trusts to know what is live.
- **Guard vs guard.** The pre-flight magnitude check read `instruction_scope(goal)`; the runtime one
  read the raw goal. Same goal, same question, two answers.
- **Exit code vs the log it printed** (added 2026-08-01). `dx build -r` emitted
  `ERROR wasm-opt failed with status code exit code: 0xc0000409`, then
  `Client build completed successfully`, then exited **0**. The deploy script trusted the exit code,
  so an unoptimized wasm — 22% larger than it needed to be — shipped to the homelab for weeks while
  the tool that built it was saying, in writing, that it had failed. Nothing was hidden; nothing
  compared the two answers.

The shape is not "a check was missing." Each pair had a correct value on both sides at some point,
and nothing existed whose job was to notice when they diverged. That is why these survive: there is
no failing assertion, only two components confidently disagreeing in different log lines.

> **The smell.** A value that is *derived twice*, *declared twice*, or *stated in prose next to the
> code it describes*. Ask: if these two drifted apart tomorrow, what would fail? If the answer is
> "nothing, until someone reads both," you have this bug already — you just do not know its value.

The fixes are all the same shape and all cheap: make one side the source and have the other read it
(`CONSEQUENCE_GATE` moved to `liberado-common` so two guards share one constant; both magnitude
checks now call `instruction_scope`), or add the thing whose job is to compare them (the deploy
smoke asserts the *in-container* config, not the mirror; `config explain` answers the authority
question from the same descriptors the daemon enforces).

Related to **#4** — a machine check overruling a human is one *specific* way two authorities
disagree. This entry is the general case, and it is usually silent rather than wrong.

---

## 7. The setting that parses, validates, and is never read

Eight instances, found in a single day (2026-08-09) once someone started changing settings and
checking whether anything happened. Ten by 2026-08-10 — and see **7b** below for the variant where
the config file was never loaded at all, which no amount of per-setting care would have caught.

A value is declared in config. It parses. It validates. It has a default, a doc comment, and often a
test proving the *loader* handles it. Then the consumer builds its own struct by hand and writes a
literal in that field's place, and the setting reaches nothing. Changing it does nothing, silently.

| The setting | Where it died |
|---|---|
| coder role model | PR #89 |
| `[coder.gate]` | PR #87 |
| `[coder.coder]` | PR #88 |
| `[coder.progress]` | `session_pack/build.rs` used `ProgressPolicy::default()` |
| `read_only_turn_limit` | `coder-runner` pinned `6` over the shared default |
| gate `enabled` | `coder-runner/src/main.rs` hardcodes `false` |
| `trace_dir` | `None` at every production call site, so the trace facility — which had a passing test — had never written a file |
| `{"interactive": false}` | the PR shepherd sent it on every goal; nothing mapped it to `Capability::AskHuman`, so every unattended goal parked asking a human a question |

That last one is the cost in full: the autonomous PR pipeline could not run *at all*, for months,
because a payload key was sent and read by nobody.

**This is not class 6.** There, two sides both held a correct value and drifted. Here the config side
is correct the entire time and simply never arrives — there is nothing to compare, because the
consumer never asked. Class 6's fix (add the thing that compares them) does not apply.

> **The smell.** A struct literal that restates configuration away from the config: `Config { flag:
> false, budget: 6, dir: None, .. }`. It compiles, every field is present, the types check, and
> nothing can tell the compiler that the literal was supposed to be `tuning.dir`. Count them — this
> codebase had **thirteen** literals of one such struct, eight of them outside the crate that owns it.

There are two directions, and they need different fixes:

| Direction | Example | What silence looks like |
|---|---|---|
| Set something nothing reads | the shepherd's `interactive` flag | payload accepted, ignored |
| Present in both, never copied | `trace_dir`, `[coder.progress]` | the setting has no effect |

**The fix is one constructor, not one instance.** A singleton is the tempting answer and the wrong
one: it makes config *reachable*, not *read* — you can still write `dir: None` at the call site with
the global in scope — and it breaks the layered per-session overrides this system needs (payload
beats profile beats default) while making tests share mutable state.

In order of strength:

1. **Make the literal impossible across crates.** `#[non_exhaustive]` on the derived struct, plus
   `from_tuning(&Tuning)` and `with_*` overrides. A new field then flows to every consumer by
   default, and shadowing becomes something you must write on purpose.
2. **`#[serde(deny_unknown_fields)]`** on config and payload structs, so a key nothing reads is an
   error rather than silence. It is now used across the tree — 24 occurrences (re-counted
   2026-11-20).
3. **A field-equality test.** Build the tuning with every field non-default, convert, serialize both
   sides, and assert every key present in both agrees — with a documented exception list. It
   enumerates fields rather than naming them, so it cannot go stale.
4. **An effective-config dump** (`liberado config check`, or a startup log with provenance). The
   only one that catches a value copied correctly and then overridden downstream, and the only one
   available to an operator mid-incident. `liberado doctor` also reports the resolved config
   directory and a config check, next to the `GET /api/health/ready` checks.

### 7b. The whole config file that was never loaded (2026-08-11)

Every instance above assumes the file was read and one value went missing. The worse case is that
**nothing was read at all**, and it looks identical from inside: every setting sits at its default,
and no setting is individually wrong.

`liberado-acp` resolved its config directory as `std::env::var_os("LIBERADO_CONFIG_DIR")` instead of
calling `liberado_config::config_dir()`, which is the four-tier resolver everything else uses — env
var, then the platform dir, then a walk up from the running binary for a `config/`, then the platform
dir as fallback. Reading the variable alone opted the surface out of the other three tiers, and no
launch path set it: not Paseo's provider entry, not `scripts/dispatch-acp-run.js`. So every ACP run
for the whole dogfood period read no `topology.toml`, no `policy.toml`, no `tuning.toml` — **no
declared project (hence no ship bar, even after PR #134 wired the gate) and an empty capability
grant.**

Three things make this class its own entry:

- **It defeats fix 1 and fix 3 above.** A `from_tuning` constructor and a field-equality test both
  operate on a `Tuning` that was loaded. Here the loader returned `Default` and every field agreed
  with itself perfectly.
- **The blast radius is every setting at once**, so the usual symptom — "I changed X and nothing
  happened" — never appears for any particular X.
- **Only fix 4 catches it.** The bridge now logs the directory it resolved and which of the three
  files exist. That one line is the difference between a silent subsystem and a checkable one.

An installed binary makes the discovery tiers useless — `~/.cargo/bin` has no repo `config/` above
it — so an explicit `LIBERADO_CONFIG_DIR` is the only reliable answer wherever the binary is
installed rather than run from `target/`.

**The rule:** before asking whether a setting is read, ask whether the file was loaded, and make
every process say which config it resolved at startup.

---

## The meta-lesson

**Every defect above passed the test suite and died on first contact with a running daemon.**

That is not an argument for fewer tests — the suite (1,492 and counting) catches regressions
constantly. It is an argument about *what unit tests can see*: they see the shapes you gave them.
The bugs live in the shapes you didn't.

So: **live-verify every slice against a real daemon before believing it.** Not as ceremony — as the
only step that has ever caught these. The pattern is so consistent that a slice which has not been
run should be treated as *unverified*, whatever the suite says. The commit messages in this repo say
"live-verified" for exactly this reason, and where they don't, be suspicious.

And when a live run does find something, **fix the test that should have caught it** — otherwise the
same class returns wearing different clothes, which is precisely what those twelve audits are.

> **The remedy is built:** Tier 1 drives these plumbing paths with a mock provider in CI, and Tier 3
> checks the deployed daemon. See the [conformance runbook](../../impl/live-conformance.md). Most of
> these failures do not need a live model: the ask seam, parked session, unenforced `Write`, and
> no-op `cancel` are deterministic plumbing and belong in the fast suite.
