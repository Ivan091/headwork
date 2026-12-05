# 2026-12-05: the board has six columns and a stored groomed mark

The board went from eight columns (Backlog, Analyzing, Your review, Up next, Working, PR review, Stuck, Paused) to six, so that each column answers one question: is it waiting to be groomed, ready to start, being worked, in review, waiting on the user, or put aside. This supersedes the column parts of `2026-12-01-board-stages-columns.md` and `2026-12-05-paused-items.md` (their Stuck, Your review, Up next and Paused columns); the rest of those entries stands.

| Key | Column | Holds |
|---|---|---|
| `backlog` | Backlog | open items without the groomed mark |
| `todo` | To Do | open items with the groomed mark, and the planned children of a started epic (chips `groomed`, `planned`, `waits for #N`) |
| `in_progress` | In progress | analyzing (an item under its analyzer), queued tasks and working tasks (chips `analyzing`, `queued, waits for a slot`, `working`) |
| `pr_review` | PR review | as before: pull request open, merged and closing |
| `needs_you` | Needs you | blocked `decision` (analysis-ready ones too), `task_lost`, `partial`, `dep_cancelled`: the digest's blocked-for-user list (`BlockReason::waits_on_user`) |
| `on_hold` | On hold | blocked `event` and `depends`, parked or interrupted tasks (chip `parked`, was `paused`), items with no task (`no task`), `paused` and `dep_paused` |

- **`/api/kanban` column keys changed.** Old to new: `backlog` stays `backlog`; `analyzing` and `working` become `in_progress`; `review` becomes `needs_you` (a `decision` block); `up_next` becomes `todo` (planned and groomed cards) or `in_progress` (queued tasks); `stuck` becomes `needs_you` (`task_lost`, `partial`, `dep_cancelled`) or `on_hold` (`event`, `depends`, parked, no task); `paused` becomes `on_hold`. A consumer that reads the old keys breaks. A BacklogItem in `/api/backlog` and `/api/kanban` gains `groomed: bool`.
- **The Needs you strip is gone.** The column replaces it. The Finished strip and the epic lanes stay. A task or part with an open ask keeps its red `needs you` badge in the column its real stage puts it in; it is not moved to Needs you.
- **Order inside a column:** cards that need the user first, then the furthest sub-stage first (working above queued above analyzing; merged and closing above PR open; planned above groomed; stalled tasks above blocked above paused), held items (a future `not_before`) after. The per-column cap stays.
- **The groomed mark** is a stored flag on a backlog item (migration `0049_item_groomed.sql`, `ALTER TABLE backlog_items ADD COLUMN groomed INTEGER NOT NULL DEFAULT 0`). Grooming's wave is the moment an item becomes ready, so the orchestrator sets it with `backlog_edit` `groomed: true` for each item of a wave the user approved. The user sets or clears it by hand: `headwork backlog edit <id> --groomed on|off`, or `backlog_edit` `groomed`. Without a stored mark the board could not tell Backlog from To Do; a derived rule (analyzed, owner, dependencies) would hide the user's own judgement.
- **Clearing.** Refused on a done or cancelled item. Cleared by `unblock`, `later` and `reopen` (the item goes back to grooming), and by finish, merge-finish and cancel, so no done or cancelled item keeps it; the `backlog-moved` event then says `groomed_cleared: true`. Moot once a task starts, since an in-progress item is placed by its task; a start keeps the mark. No change to stored statuses or block reasons.
- **Not exported.** `backlog.md` has no tag for it, so an export and an import do not carry the mark; `backlog list` shows it as `groomed`.
- **Why Needs you is a column, not only a badge.** The earlier decision kept the card in its stage and the strip on top. With six columns the blocked-for-user items fill one column of their own, so the strip would repeat it. The badge stays for the one case the column cannot hold: a running task that asks.
