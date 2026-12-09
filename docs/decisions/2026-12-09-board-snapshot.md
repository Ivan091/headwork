# 2026-12-09: a separate read-only `headwork snapshot` for the shareable board and backlog (#519)

The snapshot is a new command, not a mode of `backlog export`: that command is the `backlog.md` sync file with import
checks, hash records and backups, and a snapshot would have to pass those for a file nobody imports. It renders typed
facts (`Board`, `BacklogItem`, `ItemPlan`, the digest) through a pure `core::snapshot::render`, not the board JSON, so a
renamed field fails the build instead of a string lookup. The dashboard offers it as a browser download of
`GET /api/snapshot.md`, so the server writes nothing and the route needs no token. Items show the plan fields and the
brief's goal line only, never the full brief, so the file can be shared.

Three details differ from the plan. The header shows live and waiting workers without a cap, because `machine.max_workers`
was retired on 2026-12-03. Items carry the go fact but no night flag, because the item runner's go replaced the night list.
Ages are read from SQLite's clock (`Store::task_ages`), so the render stays free of clock arithmetic. The download link is a
plain `<a download>` in the header, which needs no script.
