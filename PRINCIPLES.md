# Principles

These rules stay in force. Ask Forrest before you change this file.

1. Keep one database. That database is the existing `liberado.db`.
2. Liberado is the only writer of that database. The phone and the desktop do not open the file.
3. Obsidian is the view. It shows the data. It also keeps the journal and the notes.
4. Keep one record for each fact. Do not add a second database. Do not keep a second task record in the vault.
5. Deploy only when Forrest says so.
6. Promote `develop` into `main` only when Forrest says so.
7. Keep security. A consequential action needs an approval that code enforces. The API needs a credential. The default bind stays on loopback.
8. Keep data integrity. A write to `liberado.db` is a transaction. A failed run must not drop a record in silence. Backup and restore stay available.

Stop and ask Forrest before you change these principles, deploy, or merge to `main`.
