# Principles

These rules stay in force. Ask for human approval before any changes to this file.

1. Keep one database. That database is the existing `liberado.db`. It is the source of truth for every
   record.
2. The Liberado daemon is the only writer of that database. Client programs and agents do not edit the
   db directly.
3. Keep one record for each fact. Do not add a second database. Single source of truth for everything.
   For example, do not keep or create a second task record in the vault in addition to the task record
   in the sqlite db.
4. One daemon serves many people. Each person has their own conversations, tasks, notes, grants, and
   approvals. No person can read or change another person's records.
5. Obsidian is one view. It holds the person's notes and the agent's notes. It is not the source of
   truth. The WebUI, a phone app, and the chat surfaces are views too.
6. Keep security. A consequential action needs an approval that code enforces. The API needs a
   credential. The default bind stays on loopback.
7. Keep data integrity. A write to `liberado.db` is a transaction. A failed run must not drop a record
   in silence. Backup and restore stay available.
8. No agent action may widen its own authority.
9. An agent may deploy to the homelab without a fresh ask. The homelab is the `[homelab]` host in the
   ops config. `config.example/ops.toml` shows the shape, and `deploy/homelab/` is the deploy path. A
   deploy anywhere else stops and asks a human.
10. Promote `develop` into `main` only when a human says to.

Stop and ask a human before you change these principles, deploy anywhere other than the homelab, or
merge to `main`. A deploy to the homelab does not need a fresh ask. Feel free to bring up suggested
changes for human review.
