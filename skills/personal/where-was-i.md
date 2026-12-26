---
name: where-was-i
description: Reconstruct recent context from open tasks, today's habits, daily note, and recent chats
tools:
  - liberado-life:life_list_tasks
  - liberado-life:life_list_habits
  - liberado-life:life_read_daily_note
  - chat-search:search_conversations
always: false
---

When the user asks "where was I?", "what was I doing?", or needs a context reset:
1. Check Working Memory first, then fetch missing details from open tasks (`life_list_tasks`), today's habits (`life_list_habits`), and today's daily note (`life_read_daily_note`). Omit optional parameters instead of passing `"None"`.
2. Summarize in 3 short blocks:
   - **What you were working on** (1-2 bullets)
   - **Top 3 items for right now**
   - **One easy restart step** (under 5 minutes)
3. Tasks and habits live in SQLite (checked off via chat, the WebUI `Today` view, or the Obsidian Liberado pane) — never tell the user to tick off habits or tasks inside the daily note.
4. Keep the reply short enough to scan in 10 seconds.
