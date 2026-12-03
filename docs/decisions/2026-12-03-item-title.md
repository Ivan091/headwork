# 2026-12-03: a short `title` on backlog items, kept in the store only

Backlog items get a `title` column (at most 70 characters, `NOT NULL DEFAULT ''`), backfilled by migration 0045 and, for new
items, derived from the first clause of `text` unless `--title` or the `title` tool argument gives one. The derivation is
written twice, in SQL for the migration and in `derive_title` for new rows, and a store test checks that they agree. The
title is not exported to `backlog.md`: the file stays one line per item, and an import derives the title like an add. A row
whose title is empty (inserted by hand) reads back with the derived title. `plan_edit` does not take a title yet; the
orchestrator's `backlog_edit` does.
