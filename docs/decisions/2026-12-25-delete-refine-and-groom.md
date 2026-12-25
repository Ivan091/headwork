# 2026-12-25: `backlog refine` and `backlog groom` are deleted

Backlog #1024, proposal 9 of #1009, accepted by the user on 2026-12-25.

## What went

- `headwork backlog refine` with its detector, the daily tick stage `refine` and the digest lines `refined for you` and `backlog refine due`.
- `headwork backlog groom`, its ticket and its explorer brief.
- The config keys `[backlog] stale_days`, `refine` and `refine_days`.

## Why

`refine` made 36 automatic edits in all, 28 dates and 8 waits; only 2 since 2026-12-12, the last on 2026-12-19. `groom` made one ticket.

## What is lost

- A date or a wait written only in an item's text is no longer turned into `not_before` or a block: set it with `backlog edit --not-before` or `backlog block`.
- The list of cleanup proposals.
- The two digest lines.

Dates and blocks already set on items stay. Old events stay in the store, and there is no new migration.

## Old config files

The whole `[backlog]` table is one retired entry (`backlog`), replacing the per-key entries, which also covered `file` and `leave_pointer`. Stripping key by key would leave an empty `[backlog]` table, which the config refuses now that it has no such table.
