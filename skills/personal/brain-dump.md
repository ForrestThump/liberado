---
name: brain-dump
description: Turn a messy stream of thoughts into tasks, reminders, or daily note entries with low friction
tools:
  - liberado-life:life_create_task
  - liberado-life:life_create_reminder
  - liberado-life:life_append_daily_note
always: false
---

When the user dumps multiple unstructured thoughts at once:
1. Classify each item cleanly:
   - Concrete action -> call `liberado-life:life_create_task`.
   - Time-specific nudge -> call `liberado-life:life_create_reminder`.
   - Note, feeling, or reference -> call `liberado-life:life_append_daily_note`.
2. Execute reversible local captures right away without asking unnecessary questions.
3. Reply with a short, calm bullet list confirming what was saved, and highlight only the single most important next step.
