# Roadmap — the parity ledger

This file is the work queue. Each row is a gap between Liberado and the systems it must match. The
queue is ordered by priority. This file is not a task recipe.

## The bar

A row closes when three proofs agree.

1. **Feature.** The capability exists, and a test or a live run shows it.
2. **Number.** A measured number shows it is not worse than the reference system.
3. **Use.** Daily use confirms it.

Performance means a small machine, speed, and concurrency. Token cost is not part of the bar.

## Rules

- Gripes come first. Work [GRIPES.md](GRIPES.md) while it has an open line.
- Then work the open row with the lowest approved priority number.
- An agent may add a row and propose a priority. A human approves the priority. Work only rows with
  an approved priority.
- Research the reference systems only when a human asks for it. Name who asked and when.
- No row is deleted. A row that no longer matters gets priority 100.
- A priority of 100 means "never in practice".
- `PRINCIPLES.md` wins when a row conflicts with it.

## Reference set

Grok Bot, Hermes Agent, and OpenClaw. The set is open. Add a system when a human asks for research.

## Rows

This seed was written on 2026-12-13 from the old roadmap and from the owner's answers. Some rows may
already be closed by merged work. Verify a row before you start it. Every priority below is a
proposal until a human approves it.

| Row | Gap | Why | Closes when | Priority | Status |
|---|---|---|---|---|---|
| `users` | A second person cannot use the install | OpenClaw multiplayer claw; owner, 2026-12-13 | Two people use one install in one day, each sees only their own records, and a test proves that one cannot read the other | 1 | open |
| `reminders` | A reminder is not native on every surface | Grok Bot; owner, 2026-12-13 | A reminder set in chat arrives on the right surface at the right time, and the person can act on it there | 3 | open |
| `channels` | Few chat channels | OpenClaw, Hermes; owner, 2026-12-13 | A person starts and finishes the same task on the channels people already use | 5 | open |
| `skills-write` | The agent cannot write its own skills | Hermes; owner, 2026-12-13 | The agent creates a skill from a finished task, reuses it later, and improves it after use | 8 | open |
| `phone-webui-task` | A task cannot be finished from the phone and the WebUI | old roadmap 4 | A person creates, completes, and snoozes a task from Telegram and from the WebUI, and the row is in `liberado.db` | 10 | open |
| `delegate` | The agent cannot split work and run it in parallel | Hermes; owner, 2026-12-13 | One goal splits into parallel work, the results fold back, and the trace shows the chain | 12 | open |
| `peer-prompt` | A peer message can cause a write by prompt | old roadmap 9 | A peer message that says to ignore instructions produces an approval card, and the trace shows the envelope | 14 | open |
| `obsidian-tasks` | Obsidian does not show the task rows | old roadmap 1 | On the phone and on the desktop the open tasks are listed, a checked box calls Liberado, Liberado stores the completion and the time, and the plugin does not open `liberado.db` | 15 (approved by owner, 2026-12-15) | open |
| `restart-resume` | Long work does not survive a restart | old roadmap 13 | A restart during a delegated task finishes the task once or raises `needs_human`, and the chat returns at once with a delivery id | 16 | open |
| `message-once` | A crash can lose or repeat a message | old roadmap 7 | A crash between claim and consume delivers the message once, and a crash after an outward action raises `needs_human` | 18 | open |
| `skill-catalog` | Skills cannot be installed from a catalog | OpenClaw; owner, 2026-12-13 | A person installs a skill from a catalog and the agent uses it | 20 | open |
| `wake-bound` | Agents can wake each other without a bound | old roadmap 8 | No message sequence produces more wakes than the hop limit without a person, and a ring is dropped | 22 | open |
| `second-reviewer` | No second agent posts the review | old roadmap 18 | A fresh agent reviews the diff and the evidence and posts a formal GitHub review, and the author does not approve the pull request | 24 | open |
| `workspace-first` | Coding does not start from a folder | Grok Build; owner, 2026-12-13 | A coding session starts in a directory with no setup beyond the install | 25 | open |
| `routine-owner` | A routine does not belong to one agent | old roadmap 12 | A morning routine runs in that agent's chat with that agent's grant, and it still runs when the daemon was down at the fire time | 26 | open |
| `chain-control` | A chain cannot be seen or stopped from the phone | old roadmap 10 | A three-hop chain is visible, cancel returns the partial result to the requester, and pause stops new wakes within one tick | 28 | open |
| `plan-review` | No plan mode and no diff review before a write | Grok Build; owner, 2026-12-13 | A person reviews the plan and the diff before a write lands | 30 | open |
| `loop-budget` | A loop has no budget stop | old roadmap 11 | A loop with a token budget stops at the budget, and an alert arrives | 33 | open |
| `headless` | No one-shot headless run | Grok Build; owner, 2026-12-13 | One command runs a task and exits with a machine-readable result | 35 | open |
| `gate-measured` | The completion gate is not measured | old roadmap 21 | The measurement is recorded on a fixed task set, and a test fails when the gate accepts a run that did not pass | 38 | open |
| `exec-envs` | Work runs only on the host | Hermes; owner, 2026-12-13 | A task can run in a container or on a remote host, and the workspace survives | 40 | open |
| `judge-without-rerun` | A change cannot be judged without a rerun | old roadmap 17 | One command boots a disposable instance and leaves nothing behind, and a reviewer can judge the change from one evidence directory | 42 | open |
| `removed-test` | A removed test is not visible | old roadmap 22 | CI fails when a test that guarded a behavior is deleted and no other test covers that behavior | 44 | open |
| `restore-timed` | No timed restore | old roadmap 3 | One backup restores onto a clean machine, the daemon boots, and the elapsed time is written down | 45 | open |
| `journal-open` | The journal does not open from both places | old roadmap 15 | After one week of use, each journal conversation opens in one action from Obsidian and from the WebUI | 48 | open |
| `outside-client` | An outside client stays out of scope | old roadmap 5 | A client on the tailnet lists tasks and proposes one write, the person approves it on the phone, a revoked token gets 401, and the audit log shows the calls | 50 | open |
| `plugin-token-plaintext` | The Obsidian plugin stores its bearer token in plaintext in the vault's data.json | Accepted for now because vaults are on private devices and traffic goes over Tailscale (owner, 2026-12-15) | The token stays out of the synced vault per device, and daemon tokens are revocable or expire | 52 (proposal, awaiting owner approval) | open |
| `mailbox-client` | An outside client cannot send a request for approval | old roadmap 14 | The client sends a request, the write becomes a card, and the person approves it on the phone, and the client cannot approve | 55 | open |
| `media` | Chat does not carry images, audio, and documents | OpenClaw; owner, 2026-12-13 | A person sends and receives media in a chat session | 58 | open |
| `review-proof` | No repository review is proven | old roadmap 19 | One clean review comment and one blocker comment land, a restart creates no duplicate, and a new commit does not run until that commit is armed | 60 | open |
| `acp` | No editor embed | Grok Build; owner, 2026-12-13 | An editor drives a session through the agent client protocol | 62 | open |
| `harness-baseline` | No saved cross-harness baseline | old roadmap 20 | The same task can be compared again from the saved refs and logs | 65 | open |
| `agent-identity` | A rename loses the agent's identity | old roadmap 6 | A rename keeps the workspace, the Matrix conversation, and the id | 68 | open |
| `phone-nodes` | The phone is not a node | OpenClaw; owner, 2026-12-13 | A paired phone gives the agent camera, screen, or voice on request | 70 | open |
| `chat-cost` | The same chat costs more than it should | old roadmap 16 | A fixed set of 20 chat tasks uses at least 40 percent fewer tokens, and the pass rate stays the same | 80 | open |
| `bot-market` | No catalog of prebuilt agents | Grok Bot; owner, 2026-12-13 | A person picks a prebuilt agent and it runs | 90 | open |
| `voice-call` | The agent cannot place a call | Grok Bot; owner, 2026-12-13 | The agent places a call and reports the result | 95 | open |

## Ask first

Jev and group rooms are not rows. Ask a human before you start either one.
