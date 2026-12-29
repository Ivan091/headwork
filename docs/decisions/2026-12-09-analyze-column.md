# 2026-12-09: an Analyze column, To Do from the go, and no groomed mark

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Epic #521 (auto-start of items and epics) made the user's stored go (`backlog_items.go_at`, migration 0052) the word that starts an item, and the analysis runner (section 17a of `docs/backlog.md`) analyzes each new idea by itself. The board still showed a second, older signal for "ready": the `groomed` mark of migration 0049 (`docs/decisions/2026-12-05-board-five-columns.md`). This entry replaces it. It supersedes the groomed parts of that entry (the To Do rule, the mark, its clearing, the Backlog tab's To Do button and `POST /api/items/<id>/groom`); the rest stands.

## What changed

| Key | Column | Holds |
|---|---|---|
| `analyze` | Analyze | items under their analyzer (chip `analyzing`) and the head of the analysis runner's queue (chip `next`) |
| `todo` | To Do | open `backlog` items with a go (chip `go`), and the planned children of an epic that is started or has a go |
| `in_progress` | In progress | as before, without the items under their analyzer |
| `needs_you`, `on_hold`, `paused` | unchanged | |

- **The board has six columns:** Analyze, To Do, In progress, Needs you, On hold, Paused. `COLUMN_KEYS` gains `analyze` in front.
- **The queue head is a fact passed in.** `core::kanban` stays pure: `ops::analysis_runner::queue_head` takes the first `[dispatch] max_analyzers` (at least 1, so a runner switched off still shows what it would take) of `Store::analysis_candidates` in a project headwork runs, and the callers hand the ids to `build` as `Options::analysis_queue`, which `ops::kanban::kanban` copies into `Marks::analysis_queue`. A card carries `analysis_next`.
- **Every groomed test reads the go.** `stage_of`, `item_stage`, `waits_as_idea` (an idea blocked on a dependency with no go), the epics whose children are planned and the chip word all use `go_at`. An epic with a go plans its children like a started one.
- **The groomed mark is gone.** Migration 0055 drops the column. Removed with it: `BacklogItem::groomed` and its `groomed` fact word, `MoveKind::ends_grooming` and the `groomed_cleared` field of the move event, the store's reads and writes, `backlog edit --groomed`, the `groomed` field of `BacklogEdit` and of the MCP `backlog_edit`, the `groom` item action (`POST /api/items/<id>/groom`, the guard's `ITEM_ACTIONS`, `ItemVerb::Groom`) and every use in `dash/`. No item carried the mark on the day of the change. The groom ticket (`POST /api/groom`, `ops/groom.rs`, section 21) is a different feature and stays.
- **The Backlog tab's To Do button is Go.** On an analyzed item it sets the go through `POST /api/items/go`, the path of `backlog edit --go on`, and the item runner starts it when it is ready. On an idea never analyzed it does Start now, as the existing action does, since the server refuses a go before an analysis. The selection bar's Go is renamed Go selected; its To Do selected is gone.
- **An item with a go leaves the Backlog tab.** The tab lists ideas, and an item with a go is a To Do card, as a groomed one was.

## Why

- One signal for "the user said start": the go starts the item (item runner), fills To Do and is what Go on the page sets. A second mark meant the board could show To Do for items the runner would never start.
- The runner's analysis is the first stage an idea passes, so the board shows it: what is being analyzed and what comes next, instead of an `analyzing` chip lost in In progress.

## Follow-up

The claude-config grooming skill may still carry a "mark groomed" step (`backlog edit --groomed on`), which now fails on an unknown flag. It is outside this repository and is left for its own change.
