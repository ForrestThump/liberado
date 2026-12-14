# Goals

Liberado is a self-hosted AI agent orchestrator and life integration system. One daemon serves several
people. It must reach, and then hold, parity with the leading personal agent systems. Each person keeps
their data, their rules, and their machine.

Each goal has one success line. The line is what you can observe.

## People

1. **One daemon serves many people.** Two people use one install in the same day, each sees only their
   own conversations, tasks, notes, and grants, and a test proves that one cannot read the other.
2. **Every surface works for every person.** The same task can be started and finished from the WebUI,
   the phone, Telegram, Matrix, the TUI, and the CLI by any person on the install.
3. **Each person keeps consequential actions.** Every outward or irreversible action can be inspected,
   approved, refused, and audited by the person it affects.

## Work

4. **Complex tasks finish.** A multi-step goal that spans tools, files, and services finishes without
   the person steering each step, and the trace shows every action.
5. **Capabilities compose.** An agent discovers, reuses, and combines existing capabilities to finish
   an unfamiliar task without new code.
6. **Work runs alone.** Recurring and event-driven work fires, retries, and reports with no one
   watching.
7. **Failures are recoverable.** An interrupted or failed run is visible, retryable, and does not lose
   work in silence.
8. **Memory survives.** Useful context from an earlier conversation is retrievable after a restart and
   after a model change.

## Life

9. **The agent does real things in a person's life.** A person asks in their own words, the agent does
   the work through general MCPs, and the result arrives where the person already is.
10. **Native reminders and UX carry the load.** A reminder set in chat arrives at the right time on the
    right surface, and the person can act on it there without opening a tool.

## The bar

11. **Parity holds.** For every row in the parity ledger, the feature exists, a measured number shows
    it, and daily use confirms it.
12. **It runs on a small machine.** The daemon serves a normal day of use on modest hardware, answers
    fast, and runs many agents at once.
13. **The system earns trust.** `liberado doctor` is green, a backup restores onto a clean machine, and
    the owner would notice within a day if it broke.
