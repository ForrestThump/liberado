# Roadmap

These are the open outcomes. This file is not a task recipe. Work on the current focus. Choose the slice. One slice is one pull request.

Search for an open pull request on the same outcome before you start. Continue that pull request when one is open.

`PRINCIPLES.md` wins when an outcome conflicts with it. A deploy to the homelab does not need a fresh ask. Ask a human before a deploy anywhere else, a merge to `main`, or a change to these principles.

You may propose a missing outcome in the pull request that proves the smallest slice. Name the goal in `GOALS.md` that it advances.

## Current focus

**Daily use drives the changes.** Fourteen mornings of real use are complete, and each pull request in that period maps to a gripe from that use.

## Open outcomes

Outcome 2 is the current focus. The other outcomes stay open. This list is not an order.

1. **Obsidian shows the task rows.** On the phone and on the desktop, the open tasks are listed, a checked box calls Liberado, Liberado stores the completion and the time, and the plugin does not open `liberado.db`.
2. **Daily use drives the changes.** Current focus. Fourteen mornings of real use are complete, and each pull request in that period maps to a gripe from that use.
3. **A real restore is timed.** One backup restores onto a clean machine, the daemon boots, and the elapsed time is written down.
4. **The phone and the WebUI finish a task.** You create, complete, and snooze a task from Telegram and from the WebUI, and the row is in `liberado.db`.
5. **An outside client stays in scope.** A client on the tailnet lists tasks and proposes one write, you approve it on the phone, a revoked token gets 401, and the audit log shows the calls.
6. **An agent keeps its identity.** A rename keeps the workspace, the Matrix conversation, and the id.
7. **A message survives a crash.** A crash between claim and consume delivers the message once. A crash after an outward action raises `needs_human`.
8. **Agents cannot wake each other without a bound.** No message sequence produces more wakes than the hop limit without a person, and a ring is dropped.
9. **A peer cannot cause a write by prompt.** A peer message that says to ignore instructions produces an approval card, and the trace shows the envelope.
10. **You can see and stop a chain from the phone.** A three-hop chain is visible, cancel returns the partial result to the requester, and pause stops new wakes within one tick.
11. **A budget stops a loop.** A loop with a token budget stops at the budget, and an alert arrives.
12. **A routine belongs to one agent.** A morning routine runs in that agent's chat with that agent's grant, and it still runs when the daemon was down at the fire time.
13. **Long work survives a restart.** A restart during a delegated task finishes the task once or raises `needs_human`, and the chat returns at once with a delivery id.
14. **An outside client is a mailbox sender.** The client sends a request, the write becomes a card, and you approve it on the phone. The client cannot approve.
15. **The journal opens from both places.** After one week of use, each journal conversation opens in one action from Obsidian and from the WebUI.
16. **The same chat costs less.** A fixed set of 20 chat tasks uses at least 40 percent fewer tokens, and the pass rate stays the same.
17. **A change can be judged without a rerun.** One command boots a disposable instance and leaves nothing behind, and a reviewer can judge the change from one evidence directory.
18. **A second agent posts the review.** A fresh agent reviews the diff and the evidence and posts a formal GitHub review. The author does not approve the pull request.
19. **One repository review is proven.** One clean review comment and one blocker comment land, a restart creates no duplicate, and a new commit does not run until that commit is armed.
20. **A cross-harness baseline is saved.** The same task can be compared again from the saved refs and logs.
21. **The completion gate is measured.** The measurement is recorded on a fixed task set, and a test fails when the gate accepts a run that did not pass.
22. **A removed test is visible.** CI fails when a test that guarded a behavior is deleted and no other test covers that behavior.

## Parked

Do not start Jev. Do not start group rooms. Ask a human before you open either one.
