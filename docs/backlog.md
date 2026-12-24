# The backlog in the store

> **The dashboard is gone.** The web dashboard was removed on 2026-12-12 (`docs/decisions/2026-12-12-dashboard-removed.md`). Where this document says "the dashboard", its board, its Backlog tab, a button or a `/api/...` route, read the console tools (`docs/internals.md`, "Console tools") and the `headwork backlog` commands that run the same ops (`ops/actions.rs`); the sections below keep the design history.

Status: built (the store, `headwork backlog`, the console tools, the spawn link, the "Needs you"
digest of section 8, the stored statuses of section 10, and the idea flow's phases F1 and F2 of section 15: analyze,
the analyzer's `analysis_*` tools and the `analysis-unfinished` guard, review, later, start from the plan).

The user's backlog of deferred work used to be one Markdown file, `S:/Code/todo.md`, edited by hand by the
old orchestrator session. A session that read it had to re-parse prose; two sessions could overwrite each other; nothing tied an item
to the task that finished it. The list now lives in headwork's store.

## 1. The model

Migration 0026 added two tables as `todos` and `todo_files`; migration 0027 renamed them (see "Renamed from todo") and
migration 0031 replaced `state` with the stored status (section 10) (`crates/store/src/backlog.rs`, pure types in
`crates/core/src/backlog.rs` and `crates/core/src/backlog/status.rs`).

`backlog_items` holds one row per item:

| Column | Meaning |
|---|---|
| `project` | The area heading: `me-sim`, `headwork`, `claude-config`, `me-studio`, `Setup`, `general` (items outside every heading, and everything that came from the Done and Cancelled or Dropped sections) |
| `section` | A `###` subheading under the project, or none |
| `text` | The item, one line, without the checkbox, the groups `added`, `not_before` and `due` came from, a trailing done or cancelled group, a status tag and a `For you:` prefix |
| `notes` | The indented sub-bullets, one per line |
| `status` | `backlog`, `in_progress`, `blocked`, `done` or `cancelled` (section 10) |
| `blocked_reason`, `blocked_note`, `status_before_block` | Only on a blocked item: why, a note, and where an unblock returns it (`backlog` or `in_progress`) |
| `owner` | `user` or `agent`: the only place ownership lives. A leading `For you:` or `For you (...):` (any case) is removed from the text when an item is added or edited, and sets `user` |
| `added`, `not_before`, `due` | `YYYY-MM-DD` or none |
| `done_on`, `done_note` | When an item was done or cancelled, and what was said |
| `task_id` | The task spawned for it |
| `position` | The backlog's order, followed by the board, an epic's children and the item runner: a new item goes last, the console's `backlog_order` moves one before another (`backlog-ordered`) |

Events: `backlog-added`, `backlog-moved` (every status move, section 10), `backlog-edited` (a change of the fields),
`backlog-done` and `backlog-dropped`, written before migration 0031, stay in the log as they are.

## 2. The `backlog.md` file (removed)

The `backlog.md` file format, `headwork backlog import` and `headwork backlog export` (sections 2 to 4 of earlier versions) were
removed on 2026-12-19 (`docs/decisions/2026-12-19-dead-words-out-code.md`). The store is the only copy of the list; `headwork snapshot`
is the shareable view. Section numbers below are unchanged.

## 5. Commands and tools

```bash
headwork backlog [list] [--project P] [--owner user|agent] [--status open|backlog|in_progress|blocked|done|cancelled|all] [--epic ID] [--go] [--json]
headwork backlog add <project> <text> [--title T] [--section S] [--owner user|agent] [--not-before D] [--due D] [--note N]... [--keep]
headwork backlog analyze <id>... [--note N]   # spawn an analyzer per item (section 15)
headwork backlog later <id>          # an item in Review back to the backlog (section 15)
headwork backlog start <id> [--keep] # an analyzed item: spawn its task from the plan, or run an epic (section 15)
headwork backlog block <id> --reason decision|event|paused --note N   # paused: put off on purpose (section 10, Paused)
headwork backlog unblock <id>
headwork backlog cancel <id> [--reason R]
headwork backlog done <id> [--note N]
headwork backlog reopen <id>
headwork backlog retry <id>          # respawn an item that is blocked task_lost or partial, or stranded (section 15)
headwork backlog relate <id> --see-also <id> | --duplicate-of <id>   # a note line on each item (section 18)
headwork backlog refine [--apply] [--json]   # open items that need cleanup, by kind; --apply makes the safe kinds (section 20)
headwork backlog edit <id> [--text T] [--title T] [--project P] [--section S|none] [--owner O] [--not-before D|none] [--due D|none] [--append T] [--go on|off] [--parent EPIC | --no-parent] [--model M] [--review N] [--merge ask|auto] [--close C] [--effort E] [--allow-ask "<cmd>"]... [--no-allow-ask] [--migration on|off] [--scene ID] [--keep on|off]   # --allow-ask and --no-allow-ask are the user's alone (no managed session; the store refuses any other actor), each command one line without backticks that runs a configured user-only command, replacing the earlier ones; the item's task carries them as its first-action Allow ask; the --model to --effort plan fields: the flag table fills those never set
```

A list line is `#<id> [<project>/<section>] <text> (owner, status, dates, task <name>, <state>)`; the status is left out
for an item in the backlog. `--status` defaults to `open` (backlog, in progress and blocked).

An item must be storable: the text is non-empty and one line, the project is non-empty and one line, the section is one line, and each note is one line (a leading `- ` is dropped). `add` and `edit` trim, read the text
as a backlog line is read (date groups become the fields, a `For you:` prefix the owner; an explicit option wins) and
refuse what is left with the reason; the store refuses it too.

The user changes items in the console or with `headwork backlog` (the orchestrator's `backlog_*` MCP tools were removed on 2026-12-08). Workers have no `backlog_*` tool, except an explorer (a task of kind `explore`, not a part):
it has a narrow `backlog_add` that adds only what the user picked in its `Backlog` ask (`backlog-unasked`
otherwise), logs `backlog-added` with its task and appends ` Source: <report>, task <name>` (`docs/decisions/2026-11-27-explore-kind.md`).
It may also create one epic for its picks (`epic`, once per pick, not counted against them, related `See also` to its own item) and
set it as the `parent` of its items (`docs/decisions/2026-12-08-explorer-creates-epic.md`).
A lead or a part (not one of an exploration) also has `backlog_add`, whose add is a proposal: a plain item for an agent (no epic, parent, `after` or owner `user`), unblocked in the backlog with a note naming the proposing task and its item (a part's lead's), and the event `item-proposed`, with no cap; the analysis runner picks it up and its grill is the user's gate (`docs/decisions/2026-12-20-proposals-go-to-analysis.md`).
An epic explorer (section 12) also has the `plan_*` tools: `plan_add` adds its epic's children with no pick cap, and
`plan_add` with `after`, `plan_depend` and `plan_undepend` order them. `backlog_analyze` on an epic spawns that explorer
(section 15).

### Finding items

Every role has `backlog_list` (read only): `project`, `owner`, `status`, `epic`, `go`, `ids`, `q` and `limit`. It
answers `{"items": [...], "left_out": n}`: one line per item with its title, not its text, at most `limit` (100 by
default), and how many matched beyond it. `ids` returns those items whatever their status (the other filters still
apply); `q` matches the title and the text in any case. `item_show` gives the whole item. The CLI `backlog list` is
unchanged.

### Arguments and refusals

Before a tool runs, the MCP server reshapes the call by the tool's input schema (`ops/coerce.rs`): a single value where
a list is expected becomes a list of one, and a numeric string where an integer is expected becomes that number, in
objects and list entries too. `argv` stays as written. A state refusal names what is allowed next: `backlog_analyze` or
`now` for an item never analyzed, starting the epic for an epic's child, unblocking or reopening before another move.
A block by the user (`backlog_block`, `backlog block`) of an item already blocked for `decision` or `event` replaces its
reason and note and keeps where an unblock returns it; a dependency block, a pause and an analysis under review are not
replaced.

An explorer asks its report's open questions before its `Backlog` ask: at most four per ask, recommended option
first, the answers in a `User's answers` section of the report, and only then the `Backlog` question
(`docs/decisions/2026-11-29-explorer-open-questions.md`, guard rule `explore-questions-unasked`).

## 6. The spawn link

`headwork spawn ... --backlog <id>` and the `backlog` argument of the MCP `spawn` tool tie a task to an item.

- The item moves to `in_progress`, linked to the task: from `backlog`, from `in_progress` when no live task holds it, or
  from `blocked` for `task_lost` or `partial` (a respawn). Anything else is refused by the guard before the task exists
  (a live task is one that is not closed, dropped or failed). A move refused after the task started leaves it running
  unlinked: the spawn output and the MCP result (`backlog_unlinked`) say so and why.
- `backlog_list` shows the task and its state.
- Where a task's state changes (`apply_in` in `crates/store/src/queries.rs`, the one place every path goes through:
  the finisher, the tick, `close --force`, a part's drop), the task-end table of section 10 moves every in-progress item
  linked to it.
- A hand finish or cancel of an item a live task holds is refused: the task finishes it, or is dropped first.

## 7. One machine

The store is local to each machine. Nothing exports the list for git to carry, so the store of one machine is the list.

## 8. "Needs you": what waits on the user

`headwork digest [--json]` lists what waits on the user, at most ten lines with the header (`core/src/digest.rs`, pure;
`ops/digest.rs` gathers the facts; the reads are in `store/src/digest.rs` and touch no network and no process). Empty
when nothing waits. In order:

Paused and `dep_paused` items never show here, whatever their owner or date (section 10, Paused).

1. `ask <id> <task>: <first words> (waiting 3h)`: asks pending or open, oldest first.
2. `backlog #<id>: <text, 80 characters> (due D)` or `(from D)`: open items whose due date is today or past, or whose
   `not_before` is today or past, by date.
3. `migration note <source>/<id>: <title>`: the notes the tick last found pending (its standing `migration-pending`
   findings; nothing is fetched, so a machine whose tick never ran lists none).
4. `pr <task>: <urls>`: open pull requests waiting for the user (definition below).
5. `finding <kind> <task> (open 5h)`: standing tick conditions older than `finding_hours` (default 3), except
   pending notes. Gate findings and `merged-idle` show at once. A `merged-idle` line ends with the cause and the action:
   `: PR merged 2h ago, not closed (<the close's refusal>); to clear: answer the ask` (or stop the job or wait for it,
   give the close go, close the lead's parts, finish the analysis, clear `keep`). Nothing is force-closed; the same text
   is in `digest --json` under `lines`.
6. `backlog #<id>: <text>`: the other open items of owner `user`.
7. `merged for you <task>: <urls> - <outcome>`: the headline of what happened without the user. One line per task whose pull
   requests merged while it was on `merge: auto`, or that closed without the user's go because it was clean (close mode
   `auto-when-clean`, `docs/leads.md`), for 24 h after the merge or close, newest first; a task in both sources has one line
   with all its pull requests. The outcome is the task's last report (its `done` summary), cut to its first line and 80
   characters, or `no report`; a close without a pull request says `no pull request`. More than 8 tasks show 8 and
   `... and N more merged for you: headwork log`. There is no separate `closed for you` line any more. The mode is the one
   the merged `pr-state` event recorded (`docs/decisions/2026-12-01-merge-auto-flag.md`).
8. `refined for you #<id>: <what changed>`: the changes `backlog refine --apply` made in the last 24 h (section 20); undo one
   with `backlog unblock` or `backlog edit`. Lines 7 and 8 come last, so they never push a waiting line out, and count toward
   the cap like any other line.
9. `backlog refine due (none in 7 days): headwork backlog refine --json`: open items exist and no refinement read was logged for
   `refine_days` days (default 7; section 20). Last of all.

Items linked to a live task (any state but closed, dropped or failed), done or cancelled items, and items with a future
`not_before` are left out; an item whose linked task is over waits again. When more than nine items
wait, eight show and the last line is `... and N more: headwork digest`. Below them a `Decided for you` heading lists the
disputes settled without the user in the last 48 hours, with how to reverse each: the reviewer's keeps of one review on one
line (`Review 12 of x: findings 30, 31 kept by the reviewer; x fixes them; to reverse: headwork review reopen 30 31`), each cited
accept on its own line (`Review 12 of x: finding 33 (summary) accepted on x's citation <file:line>; to reverse: headwork review reopen 33`),
and the timeout decisions of older builds as before (`docs/review-flows.md`, section 16).

A pull request waits for the user when it is open in the `prs` rows, its task is `in_review`, and the task's newest
session has ended or is marked as waiting on the user (`sessions.waiting_since`), or there is no session. The user is
the one who can review or merge it; a session that still works on it is not waiting for anyone.

Where it shows:

- On top of `board` and `status` (the commands, not `--json`), above
  `headwork recap <name>`, in the mechanical recap a park stores, and at the top of the summary
  `resume` writes (`recaps/park-<id>.md`).
- Once a day, as a host notification: the tick's `digest` stage, when `push` is on (default), the local hour
  is `push_hour` (default 9) or later, the digest is not empty and no `digest-pushed` event carries today's
  local date. A host that is down sends nothing and logs nothing, so the next tick tries again.

These three numbers are constants in code (`DigestConfig`), not config keys.

## 9. Renamed from todo

The feature was called "todo" until migration 0027. The old command alias `headwork todo`, the `todo_*` tools, `spawn --todo`
and the `todo` argument and `todo_unlinked` result key of the MCP `spawn`, `backlog --state` and `backlog done --drop` are removed;
what remains is listed below.

| Was | Is | Until removed |
|---|---|---|
| Tables `todos`, `todo_files`, index `todos_by_task` | `backlog_items`, `backlog_items_by_task` (`backlog_files` was dropped by migration 0070) | nothing to keep: migration 0027 moves the rows and rewrites the event types `todo-*` to `backlog-*` |
| Config `[todo]` | `[backlog]` | no longer read: an unknown-key error since the 2026-11-25 entry was dropped |
| The folder `<home>/todo-backups` | `<home>/backlog-backups` | left in place: never listed, pruned, moved or deleted; new copies go to the new folder |
| Item state `open`, `done`, `dropped` (migration 0031) | status `backlog`, `in_progress`, `blocked`, `done`, `cancelled` | `/api/backlog` still reads `state` with `open` (backlog, in progress, blocked), `done`, `dropped` (cancelled) and `all`; the CLI `--state` and the `state` argument of `backlog_list` are gone |
| Event `backlog-moved` for a move of the generated file | `backlog-file-moved` | events written before keep the old name |

The spawn result carries `backlog_unlinked`; events are `backlog-*` with no alias. The earlier migration note `2026-11-26-todo-in-store` now uses the backlog names and points
to `2026-11-26-todo-to-backlog`.

## 10. Stored statuses

Each item's status is stored. Every move goes through one pure guard, `transition(from, to, actor, facts)` in
`crates/core/src/backlog/status.rs`, and adds through `transition(None, backlog, ...)`. A move is written by one store call, `Store::move_backlog_item`, which writes the row and the event
`backlog-moved` (`item`, `from`, `to`, `actor`, `reason`, `kind`, `task`) in one transaction. The design is
`S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`; this is its phases P1 and P2 (dependencies and epics are P3, section 11; no automatic respawn yet; a respawn by hand is `spawn --backlog` of a `task_lost` or `partial` item). Decisions: `docs/decisions/2026-11-27-stored-backlog-statuses.md`.

| Status | Meaning |
|---|---|
| `backlog` | Wanted, not started |
| `in_progress` | Spun up: a task works on it, or is about to; a plain item left with none is named by the `item-stranded` finding (`docs/operations.md`, "Items with no task") |
| `blocked` | Cannot move until something happens; `blocked_reason` is `depends`, `task_lost`, `partial`, `decision`, `event`, `dep_cancelled`, `paused` or `dep_paused`, with a note and the status to return to; `paused` and `dep_paused` are the user's deliberate pause, see Paused below |
| `done` | Finished |
| `cancelled` | Not wanted any more; kept in the store, never exported (it replaces `dropped`) |

Actors: the user (the CLI with no `HEADWORK_SESSION`; the role is the store's row of the session `HEADWORK_SESSION` names,
never `HEADWORK_ROLE`; an unknown session acts as a worker; the stored word `orchestrator` reads as the user),
an explorer (an epic explorer's `plan_*` tools, section 12: its epic's children, and its epic itself only for `plan_finish`;
an exploration adding its picks with `backlog_add` adds plain items), a worker (its own linked item only; an item's
analyzer also blocks its item for review with `analysis_finish`, section 15) and headwork (close, tick, hooks).

| From | To | Who |
|---|---|---|
| (new) | `backlog` | user, explorer (`plan_add` for its epic's children, `backlog_add` for picks), headwork |
| (new) | `blocked` (`depends`) | explorer, on its epic's children (a `plan_add` with an open dependency is added, then settled to `depends`) |
| `backlog` | `in_progress` | user (`backlog start`), headwork; refused for an item whose project headwork does not run; a bare start (`via plain`) by the user of an item never analyzed is refused (`NotAnalyzed`), a spawn (`via spawn`) and headwork pass (section 15) |
| `backlog`, `blocked` (`decision`, `task_lost`, `partial`) | `in_progress` | user: `backlog analyze` (`via analyze`, move kind `analyze`, section 15); headwork, the analysis runner, only from `backlog` and only for an item never analyzed (section 17a) |
| `in_progress` | `blocked` (`decision`) | headwork at the end of the item's analyzer, a worker on its own item (`via analysis`, move kind `analysis`, the link ended, section 15) |
| `blocked` (`decision` or `event`), from `in_progress` or `backlog` | `backlog` | user (`backlog later`, `backlog_later`), refused while a live task is linked (`TaskWorks`); move kind `later`, section 15; a `task_lost`, `partial` or dependency block is refused (they respawn), and so is an epic's block other than an analysis block |
| `in_progress` (an epic) | `done` | its explorer (`plan_finish`), only while none of its children is open; the link to the explorer ends |
| `in_progress` (no live task) | `in_progress` | user, headwork: a new task linked |
| `in_progress` | `done` | headwork: the task-end table |
| `backlog`, `in_progress`, `blocked` (not an epic, no live task) | `done` | headwork (`via named_by_pr`): a pull request of the item's project merged and names it as `backlog #N` in its title, body or a commit message (the tick reads each merged pull request once, event `pr-names-read`, and notes `named by merged pull request <url>`); `backlog reopen` undoes it |
| `done` (linked to a live task) | `in_progress` | headwork: the task, merged, opened another pull request; refused when the move names another task or the item's project has no task path |
| `done`, `blocked` (linked to a task that is over) | the same | headwork: the link ends (`Unlink`) |
| `in_progress` (an epic linked to the ending task) | the same | headwork: its explorer merged or closed, the link ends (`Unlink`, section 12) |
| `backlog`, `in_progress`, `blocked` with no live task | `done` | user (`backlog done`) An epic may be marked done this way too, also while a child is open; the board then hides it |
| `in_progress` | `blocked` | worker on its own item (`item_block`) and the user (`decision`, `event`); headwork (`task_lost`, `partial`); headwork (`decision`) on an epic, the runner's churn cap (section 13) |
| `backlog` | `blocked` | user (`decision`, `event`); explorer (`depends`, its epic's children); headwork (`depends`, `dep_cancelled`) |
| `blocked` (`depends`) | `blocked` (`dep_cancelled`), and back | headwork only, keeping the status before the block (section 11) |
| any open item with no live task | `blocked` (`paused`) | user (`backlog block --reason paused --note "<why>"`); never a worker (`item_block` does not offer it); a blocked item may be paused too, and its earlier block is kept in the event (see Paused) |
| `blocked` (`paused`) | the block before the pause, else the status before | user (`backlog unblock`); a worker's `item_unblock` and headwork are refused (`PausedByUser`) |
| `blocked` (`depends`, `dep_cancelled`) | `blocked` (`dep_paused`), and back | headwork only, keeping the status before the block (section 11) |
| `blocked` | the status before; but `backlog` for any block but a dependency one that came from `in_progress` when no live task is linked (not an epic, not an analysis block) | user (`backlog unblock`), worker on its own item (`item_unblock`, its own task is live, so it returns to `in_progress`), headwork (none of them lifts a `paused` block, see the row above); from an analysis block it is the user's start after the review (section 15) |
| `blocked` (`task_lost`, `partial`) | `in_progress` | user, headwork: a respawn |
| `blocked` (`task_lost`, `partial`) | `backlog` (an epic: `in_progress`) | user (`backlog unblock`) with no live task: the item starts again as any in the backlog, a plain item by its go or `backlog start`, an epic's child, a re-plan too, by its runner |
| `backlog`, `in_progress`, `blocked` with no live task | `cancelled` | user (`backlog cancel`); explorer on its epic's `backlog` and `blocked` children (`plan_cancel`) |
| `done`, `cancelled` | `backlog` | user (`backlog reopen`, `backlog_reopen`), clearing `done_on` and `done_note` and ending the link (a done item may still be linked to its merged task) |

Refused: a worker touching an item its task is not linked to; an explorer outside its epic; anyone but headwork
finishing an item a live task works on; a cancel while a live task works on it, at the store (the ops-level cancel drops the
task first, see below); `cancelled` on a `done` item; a cancel without a reason; a move to the status the item already has (headwork turning a `depends` block
into `dep_cancelled` or back is a move to another block, not to the same one); a start or respawn, by anyone, while the item
has a dependency that is not done, a cancelled one or a paused one (`#N (paused)`); a pause of an item a live task works on (`TaskWorks`), or of an epic while a live task works on a child (`ChildrenWork`); an unblock of a `paused` block by a worker or headwork (`PausedByUser`).

What a task's end does to each `in_progress` item linked to it (`on_task_end`, applied by the store's `task_ended` to
every such item, inside the transition):

| Task becomes | Item |
|---|---|
| `merged` | `done` today, note `task <name> merged <urls>`; the link stays while the task lives (move kind `merge_finish`) |
| `closed` by the task itself (its `done`, or the close after a merge; the item never saw `merged`) | `done`, note `task <name> merged <urls>`, or `task <name>, no pull request` |
| `closed` by the user (`force-close`: `headwork close <name>`, the console's `task_close`; for a standing session the checked close after its release) with merged pull requests, or after a `done` report (newest report `done`, or a stored `report` output) | `done`, as above |
| `closed` by the user with no merged pull request and no done report | `blocked` (`task_lost`), note `task <name> closed, no pull request`, with `: <summary>` of the worker's newest report when that was `blocked` (one line, no brackets); back to `backlog` on unblock (an epic: `in_progress`), link ended |
| `dropped`, `failed` | `blocked` (`task_lost`), note `task <name> dropped` or `failed`, back to `backlog` on unblock (an epic: `in_progress`), link ended; but `done` with the merged note when the task had merged pull requests (it took its merged item back for a later pull request) |
| any other state | no change |

When the ending task is the item's analyzer (section 15), `on_analyzer_end` replaces this table: `merged` or `closed`
block the item `decision` for the user's review, `dropped` or `failed` block it `task_lost`.

A worker's `done` takes `outcome`: `done` (default) or `partial`. With `partial`, once the close has begun the store
(`Store::record_partial_outcome`) blocks every in-progress item linked to the task as `partial` (note `task <name>
partial: <the summary, one line, without brackets>`) and logs `task-outcome`; `on_task_end(Merged | Closed, Partial)` is that
row of the table. An item the merge already finished stays `done`: say `partial` before the pull request merges.


The other items linked to the task (`on_linked_end`): when a merged task goes back to `in_review` (a later pull
request), its `done` items go back to `in_progress` (move kind `unfinish`: link kept, done date cleared). When the task is
`closed`, `dropped` or `failed`, a `done` item loses its link and its note becomes `task <name> merged <every merged
url>`, and a `blocked` item loses its link and keeps its block (move kind `unlink`, target `Unlink`, logged as
`backlog-moved` with the same `from` and `to`) (an unblock of a `task_lost` item returns it to the `backlog`,
for its starter to pick up). A `cancelled` item is never touched. A move the guard refuses there is
logged as `backlog-move-refused` and never fails the task's transition.

Every allowed move carries its link and date effects (`ItemMove::link`, `ItemMove::dates`); the store only applies
them. A block note, a cancel reason or a done note over several lines is refused. A block note may not hold `[` or `]`
(it sits in the status tag), and a done note must pair its parentheses (it sits in the trailing `(done D: note)` group);
a cancel reason is never exported, so only its line count is checked.

### Paused

An item the user puts off on purpose is blocked with the reason `paused` (decision: `docs/decisions/2026-12-05-paused-items.md`). There is no
stored status for it: the item stays `blocked`, with a note and the status to return to (`status_before_block`). `BlockReason::is_pause()` and
`BacklogStatus::is_paused()` tell it.

- **Pausing**: `backlog block <id> --reason paused --note "<why>"`; only the user
  may pause. Any open item may be paused: in `backlog`, in progress with no live task, or blocked for any reason. A live task on the item refuses it (`TaskWorks`).
- **A blocked item that is paused**: the pause's `backlog-moved` event records `from_blocked_reason` and `from_blocked_note`. The unpause puts
  that block back, so a paused review is a review again and a paused lost task is a lost task again. Any other item returns to `status_before_block`.
  The pause and restore events carry `pause: true`, and the lookups of the newest move into a block (`latest_block_event`, `newest_block_move`)
  skip them, so the analysis block, a grill, a re-plan and lost-task detection read the same across a pause.
- **Epics**: pausing an epic pauses each of its open children not already paused, with the note `paused with epic #N`. A live task on a child
  refuses it (`ChildrenWork`) and the whole move rolls back. Unpausing the epic resumes exactly the children with that note; a child paused on its own stays paused.
- **Dependants**: an item that depends on a paused item goes from `depends` to `dep_paused` (note `#N paused`), by `settle_dependency_block`
  (section 11). A cancelled dependency beats a paused one, which beats an open one. Only direct dependants switch; an item waiting on a `dep_paused` item stays `depends`.
- **Resume**: `backlog unblock` (`backlog_unblock`, or the console's `backlog_unblock`) is the only way back, by the user. A
  worker's `item_unblock` and headwork are refused (`PausedByUser`). There is no wake-up date.
- **Left alone**: no automatic handler touches a paused or `dep_paused` item. The guard refuses a start, an analysis and a respawn
  from them; the item runner, the resume, the epic runner and `backlog refine` skip them; the digest never shows them. One exception: a merged
  pull request that names `backlog #N` still finishes a paused item (`via named_by_pr`), because the work is delivered.
- **Older builds**: migration 0048 widens the check on `blocked_reason`; an older headwork refuses the migrated store (`SchemaTooNew`), and cannot
  import a `backlog.md` exported with `[blocked: paused ...]` tags.

### The go and the board's columns

The board's To Do column is built from the user's stored go (`backlog_items.go_at`, migration 0052; section 17), and its Analyze
column in front of it from the analysis runner (section 17a). The per-item flag of migration 0049 is gone (migration 0055 drops
the column; decision: `docs/decisions/2026-12-09-analyze-column.md`).

- **Analyze**: the items under their analyzer (in progress, linked to it; chip `analyzing`) and the head of the runner's queue
  (chip `next`): the first `[dispatch] max_analyzers` (at least 1) of `Store::analysis_candidates` in a project headwork runs
  (`ops::analysis_runner::queue_head`, handed to `core::kanban` as `Marks::analysis_queue`). An idea behind the head is no card.
- **To Do**: the open `backlog` items with a go (chip `go`), and the planned children of an epic that is started or has a go
  (`waits for #N` while a dependency is open); the children follow their epic and carry no go of their own. A go is cleared by the
  moves that end it (`MoveKind::ends_go`), so a finished, cancelled, reopened or analyzed-again item leaves To Do.
- **Idea**: an open top-level item with no go. It is no card (unless it heads the analysis queue) and is listed by `backlog list`. One blocked `depends` that returns to the backlog and has no go is still an idea.
- **Go** (`backlog edit --go on`, or the analyzer grill's Go pick): on an analyzed item it sets the go, and the item runner starts it once it is ready; on an idea never analyzed, `backlog start --now` starts it, since the go is refused before an analysis.
- **Moot once a task starts**: an in-progress item is placed by its task, and a start keeps the go.

### Surfaces (P2)

- **Worker tools**: `item_block` (`decision` or `event`, a note, optional `id`) and `item_unblock` for the item the worker's
  task is linked to; the guard's worker rows refuse any other item (`NotLinked`) and any other reason. The block keeps
  the link, so the task ending does not make the item `task_lost`; once the task is over the link ends and the block stays.
- **An item for every spawn** (decision D1): `spawn` without `--backlog` adds an item for the task after it started
  (`ops::backlog::auto_item`): text the goal line of the brief (`core::backlog::goal_line`: the first line with words,
  without markdown marks and a leading `Goal:`, at most 160 characters; `Task <name>` when it cannot be written), project
  the task's, owner `agent`, added and moved to `in_progress` linked to the task, both by headwork. A failure leaves the
  task running and says so in `backlog_unlinked`.
- **Cancel drops the task**: `backlog cancel` and `backlog_cancel` on an item with a live task first drop and close the
  task through the checked drop (`ops::backlog::drop_live_task`; nothing is dropped when the cancel itself would be
  refused: the item is not open, or no reason was given), then cancel the item. A close that fails after
  the drop leaves the item blocked as `task_lost`; cancelling it again finishes the job.
- **Digest** (section 8): blocked items with the reason `decision`, `task_lost`, `partial` or `dep_cancelled` (never `paused` or `dep_paused`) show as
  `blocked #<id> (<reason>): <text> - <note>` after the dated items, and are in the digest's "Needs you"; `depends`
  and `event` blocks wait on something else and do not.
- **Kanban**: paused and `dep_paused` items sit in the Paused column (`backlog list`, `board`).
- **Ideas**: `backlog list` shows the ideas (status `backlog`, no go); `backlog add`, `edit --go on`, `analyze`, `start` and `cancel` act on them.

## 11. Dependencies and epics (P3)

Migration 0032 gave items a `kind` (`item` or `epic`), a `parent_id`, and the columns `brief`, `task_kind`, `model`, `review`
and `respawns`; the table `backlog_deps (item_id, depends_on_id, added_by_task, created_at)` holds the edges. Only `kind`,
`parent_id` and the edges are used by this phase; the epic explorer (P4, section 12) writes and reads `brief`, `task_kind`,
`model` and `review`, the epic runner (P5, section 13) reads them, and `respawns` counts the respawns of a resume (P6, section 14).
Design: `S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`, section 3.

### Dependencies

`item` depends on `dep` ("`item` waits for `dep`"). Many to many, across projects and epics. The pure guard
`core::backlog::check_dependency` refuses, in this order: an item that depends on itself; an item that is not in `backlog` or
`blocked` (`in_progress`, `done` and `cancelled` take no dependency, so a started task is never stopped by a new edge); a
`blocked` item whose status before the block is not `backlog` (a block out of `in_progress` takes no dependency); a
`cancelled` dependency; and a cycle (`would_cycle` returns the path, the refusal prints `#1 -> #2 -> #1`). A dependency that
is already `done` is allowed and gates nothing until it is reopened. Adding an edge that exists changes nothing.

Everything is stored and event-driven, in the transaction of the move that causes it, and logged as `backlog-moved` by
headwork. One store function, `settle_dependency_block`, makes the block of an item match its dependencies, whatever ended
the block or changed them; `write_move` calls it for every dependant of an item after any move of that item (done,
cancelled, reopened, unfinished, blocked, unblocked, started) and for the moved item itself, and adding or removing an edge
calls it for the item, so the CLI, the MCP tools, `task_ended` and close all pass through it. It looks only at an item in
`backlog` or blocked `depends`, `dep_cancelled` or `dep_paused` (an item in progress, done, cancelled or blocked for another reason is left
alone) and applies the first row that fits:

| Its dependencies | The item |
|---|---|
| one is `cancelled` | blocked `dep_cancelled`, note `#<dep> cancelled` (a block `depends` or `dep_paused` becomes `dep_cancelled`, keeping `status_before_block`: a headwork-only row of the guard) |
| none cancelled, one paused (a direct dependency) | blocked `dep_paused`, note `#<dep> paused` (a block `depends` becomes `dep_paused`, the same headwork-only row) |
| none cancelled or paused, one not done | blocked `depends`, note `#<first not-done dep>` (a block `dep_cancelled` or `dep_paused` becomes `depends`, the same headwork-only row) |
| all done, or none | a block `depends`, `dep_cancelled` or `dep_paused` is lifted to its `status_before_block` |

So the changes read as:

| Change | Effect on the dependant |
|---|---|
| add a dependency that is not done | in `backlog`: blocked `depends`; blocked for another reason: keeps that block until it is lifted, then `depends`; logs `backlog-depended` |
| add a dependency that is done | no change; logs `backlog-depended` |
| a dependency becomes `done` | freed when nothing else it waits for is open or cancelled |
| a dependency becomes `cancelled` | `dep_cancelled` |
| a dependency is paused | `dep_paused`, for its direct dependants only (a dependant of a `dep_paused` item stays `depends`); pausing an epic pauses its children, so their dependants follow |
| a dependency is unpaused | back to `depends`, or freed when nothing else it waits for is open, cancelled or paused |
| a dependency is reopened or unfinished | blocked `depends` again: a done dependency reopened re-blocks its dependants in `backlog` (this replaces "reopening does not re-block"), and a cancelled one reopened turns `dep_cancelled` into `depends` while it is open; dependants already started or finished are left alone |
| remove a dependency (`backlog-undepended`) | settled again: the last cancelled edge gone with open ones left gives `depends`; nothing left to wait for frees it |
| the user unblocks a `depends`, `dep_cancelled` or `dep_paused` block by hand while an edge is open, cancelled or paused | refused (`MoveRefusal::Dependencies`, naming the waiting ids such as `#4 (open), #3 (cancelled), #5 (paused)`), with no event; finish the dependency or remove the edge |
| a `decision`, `event` or other block with an open or cancelled edge is unblocked by hand | lifted, then settled at once to `depends` or `dep_cancelled`, so the item cannot start |

A start, respawn or relink (an item in progress whose task is no longer live, linked to a new task) is refused for any actor
while the item has a not-done, cancelled or paused dependency (a paused one counts as not done; `MoveFacts` `open_dependencies` and `cancelled_dependencies`; the
refusal names them), and so is the unblock of a `depends`, `dep_cancelled` or `dep_paused` block. The decision of what to block lives in
the pure `core::backlog::dependency_block`, and `WaitingDependencies` counts and names the waiting dependencies once for the
guard's facts and the refusal text. A dependency is added only to an item in `backlog`,
or blocked with `backlog` as the status to return to: a block out of `in_progress` (`task_lost`, `partial`, or a worker's
`decision`) takes none.

#### Edges that wait for the install

An edge waits for `merged` (the default: the dependency is done) or for `installed`: the dependency is done **and** its merge
commits are in the headwork binary that is installed. `backlog_deps.needs` holds the word (migration 0072; the CHECK allows
only these two). An `installed` edge is allowed only on a dependency of the project `[update] project` names, the project
headwork installs itself from (`ops::installs::check_installable`); any other project is refused when the edge is set, and so
is an epic, which has no merge of its own: name the child that is needed.
It is set with `backlog depend <id> --on <ids> --installed`, the MCP `backlog_add` list `installed` (next to `after`, which stays
`merged`) and `plan_depend` with `installed: true`; an edge that exists takes the new need and loses its install mark.

A done dependency that the install has not reached is a fifth set in `WaitingDependencies` (`uninstalled`, after `open` in the
order above): the dependant is blocked `depends` with the note `#<dep> (merged, not installed)`, `BacklogItem.uninstalled_deps`
lists such ids, the dependency's `dep_action` label is `merged, not installed` with no action, and `dep_frontier` keeps it as a
leaf: it is done but still holds the item. The store keeps no git; the tick stage `installs` (before `epics`) asks
`installs_pending` for the done dependencies of `installed` edges and `merged_pr_urls` for the merged pull requests of each:
those of the tasks in `item_tasks` with the role `worker`, `respawn` or `replan` (the task link of a done item is cleared when
its task closes), in the repository of the `[update] project` (the first `allowed_repos` entry, without regard to case); pull
requests elsewhere are ignored, and ones recorded only on a lead's part tasks are not found. It reads each one's merge commit
from the git host (`GitHost::pr_merge_commit`) and runs `git merge-base --is-ancestor <merge> <installed>` for each in the
headwork project's main checkout; when all are ancestors, `mark_dependency_installed` stamps the edges (`installed_at`) and
settles the dependants.
The installed commit is the `commit` of the newest `update-installed` event (else the commit in its `to` line), else the
running build's `HEADWORK_COMMIT`. The merge commits are kept on the edge (`merge_commit`, one per line) and read again only
when the number of merged pull requests differs from the number kept; a dependency found not installed is not checked again
until the installed commit changes (`checked_for`) or it gets another merged pull request. The install marks survive the close
of the dependency's task; leaving `done` clears them, and so does becoming `done` again. A read that fails (the host or git
fails, no installed commit is known) leaves the item blocked and raises a `tick-error` naming the dependency; it never stops the
tick. A done dependency with no merged pull request in that repository can never be installed: its `tick-error` also tells the
user once, naming the waiting items and the `headwork backlog undepend <id> --on <dep>` that removes each edge. A task whose item still has such an edge is also refused at the start (`Dependency::MergedNotInstalled`,
`Refusal::DependencyNotInstalled`, `dependency-not-installed`).

A block that is not `depends`, `dep_cancelled` or `dep_paused` is never lifted by a dependency: a `decision` or `event` block stays until it is lifted by hand, and then the dependencies are settled.
The user change dependencies (`backlog depend`, `backlog undepend`, `backlog add --after`, and the
tools `backlog_depend`, `backlog_undepend`, `backlog_add` with `after`); an epic explorer orders its own epic's children
(`plan_add` with `after`, `plan_depend`, `plan_undepend`, section 12); any other worker is refused, and an exploration's
`backlog_add` adds plain items, plus one epic for its picks and that epic as `parent`; never a dependency.

### Epics

An epic is an item of kind `epic` that groups items: `backlog add --epic`, `backlog_add` with `epic`. A child is added with
`--parent <epic>` (`parent`). One level only (`core::backlog::check_parent`): a parent must be an epic, an epic has no parent.
The kind and the parent are fixed at add time. `backlog list --epic N` and `backlog_list` with `epic` show an epic's
children; a line shows `epic`, `in epic #N` and `after #a, #b`, and the JSON of an item carries `kind`, `parent` and `deps`
(the ids it depends on). Since P4 (section 12) a start of an epic spawns its explorer, which adds, orders and cancels the
children (`plan_add`, `plan_depend`, `plan_cancel`) and finishes the epic (`plan_finish`); since P5 the epic runner
(section 13) starts the children as their dependencies finish; a child starts when its dependencies are done.

### Starting the dependencies

`core::backlog::dep_action` names what each dependency is and what starts it (`docs/decisions/2026-12-08-start-dependencies.md`):

| The dependency | Label | Action |
|---|---|---|
| idea, never analyzed | `idea` | Analyze |
| analysis ready (blocked `decision` after an analysis) | `analysis ready` | Approve (`start_or_approve`) |
| analyzed, in the backlog | `analyzed` | Start |
| analyzing, working, queued, PR open, merged and closing, parked | the stage | none: it is moving |
| blocked `depends` itself | `waits` | none: its own dependencies come first (the frontier) |
| blocked `task_lost`, `partial` | `task lost`, `partial` | Retry |
| paused | `paused` | Resume, by choice only |
| blocked `dep_cancelled`, `dep_paused`, `decision`, `event`; cancelled; done; `For you` | the reason | none |
| child of an epic not started | `in epic #P (not started)` | Start epic #P |
| child of a started epic | `epic #P runs it` | none (#512) |

`core::backlog::dep_frontier` is the item's transitive not-done dependencies that wait for nothing open themselves. A dependency
with a future `not_before` and a paused one are left out of the default selection. `headwork backlog start-deps <id> [--only
<ids>]` and `POST /api/items/<id>/start-deps` run each frontier dependency's action on its own and answer one result per
dependency.

### The bridge to the task `depends_on`

`tasks.depends_on` (`spawn --after`, "merged first") stays for ad-hoc tasks. For backlog work the item graph is the order: an
item is unblocked when its dependencies are `done`, which happens when their tasks merge, the same moment the task gate
opens. So `spawn --backlog N --after <task>` is refused when item N has item dependencies (two sources of order); without
item dependencies `--after` still works.

### Out of scope

The epic explorer and its `plan_*` tools came with P4 (section 12), and the epic runner that spawns children when their
dependencies are done with P5 (section 13), and the part-by-part merge rule with section 16. `headwork graph` draws item
nodes and edges.

## 12. The epic explorer (P4)

Design: `S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`, section 2 (lifecycle steps 1, 2 and 6). Decisions:
`docs/decisions/2026-11-28-epic-explorer.md`. The plan fields are migration 0032's columns, with `merge` (0046) and `close` and
`effort` (0047; `docs/decisions/2026-12-04-flag-table.md`); a field left out takes the flag table's value
(`core::flags::defaults`) at the start. Migration 0033 adds `tasks.epic_id`, the explorer's role.

| Field | Set by | Never set |
|---|---|---|
| `keep` (migration 0081): the item's task starts as a standing session | the user: `backlog add --keep`, `backlog start --keep`, `backlog edit --keep on\|off`, the console's and desk's `backlog_add`, `backlog_edit` and `backlog_start`; `plan_add`, `plan_edit` and `analysis_brief` have no such field, and `plan_list`, `item_show` and `backlog show` read it | a plain task |

### Spawn: the epic's analyzer

P4 spun an epic up with `backlog start`, which spawned its explorer (`ops::epic::spin_up`, slug `epic-<id>-<words>`, plan
file under `epics/`). Since the idea flow (section 15) that path is gone: an epic's explorer is its analyzer, spawned by
`backlog analyze` like any item's (slug `a<id>-<topic words>` (`idea-<id>-` before 2026-12-19), plan file `<home>/ideas/<id>-<topic words>.md`, never committed),
and `backlog start` of an analyzed epic spawns no explorer: the epic moves to `in_progress` and the runner starts its
children. The spawn records the epic on the task (`SpawnRequest::epic`, `tasks.epic_id`); the plan
file is always `<home>/ideas/<id>-<words>.md` (section 15, "Stored first"), with or without `brief_writable`. An epic P4 spun up keeps its `<home>/epics/` file: the runner's re-plans and
`explore` children write the file that exists (`ops::epic::epic_plan_file`: the legacy `epics/` file when it is there, else
the `ideas/` one).

### Who is an epic explorer

A task of kind `explore`, not a part, whose row records an item that is an epic (`tasks.epic_id`, migration 0033), written
once by the spawn: `ops::epic::explored_epic`, which reads the recorded item (`epic_of`) and checks its kind in the store,
so the analyzer of a plain item (which records its item too, section 15) is no epic explorer and gets neither the `plan_*`
tools nor the epic rules section; once its `analysis_split` makes the item an epic, the `plan_*` tools reach it, but its
rules stay the analyzer's section (section 15). The role is not read from the item link, so it survives `plan_finish` and the release of the
epic at a merge, and a task merely linked to an epic's child gets no `plan_*` tools. The epic runner (section 13) spawns
every `explore` child, re-plans among them, with `epic` set through the same spawn path. The tools that change the plan (`plan_add`, `plan_edit`, `plan_depend`,
`plan_undepend`, `plan_cancel`, `plan_finish`) are refused while the epic is not `in_progress`; `plan_list` always works.
The `SessionStart` hook reads the same field for the rules, so they never change after the session starts. Its rules get the section
"You explore an epic" instead of "You explore: a report, then the Backlog ask" (`rules/explorer.md`). It keeps the
exploration's `backlog_list` and `backlog_add`, but its rules give it no `Backlog` ask. Decision D4 (the spin-up as the
user's go for the whole plan) is superseded for epics started from the list: the user's go is the start after the review of
the analysis (section 15).

### Tools (`EPIC_TOOLS`)

Listed and callable only for an epic explorer; any other session is refused. Each acts as `BacklogActor::Explorer` with the
explorer's task as the acting task and `actor_epic` its epic, logs its events with the task.

| Tool | What it does |
|---|---|
| `plan_list` | the epic (id, text, project, status) and every child: status with its block, `deps`, `task_kind`, `model`, `review`, `has_brief`, the linked task and its state |
| `plan_add` | a child of the epic (`text`, required `brief` with no `Writes:` line, `kind` default `code`, `model`, `review` 0 to 3, `merge` (`ask` or `auto`; `auto` refused with `review` 0), `close`, `effort`, `after`, `project` (any project headwork runs, the epic's by default), `section` default the epic's, `owner`); refused with the runner's own reason (`core::backlog::child_refusal`) for a child the runner would never start; a dependency may be any item, and an open one leaves the child blocked `depends`; the `Backlog` pick cap does not apply |
| `plan_edit` | the text, brief, kind, model, review, merge, close or effort of a child in `backlog` or `blocked` with no live task, under `plan_add`'s rules |
| `plan_depend`, `plan_undepend` | a child's dependencies, through the dependency guard, with the task as `added_by_task` |
| `plan_cancel` | a child in `backlog` or `blocked` with no live task, through the guard; never drops a task |
| `plan_finish` | the epic to `done`, its link ended; refused while a child is open, naming each (`#4 (backlog), #5 (in_progress)`), except the child linked to the explorer's own task (a re-plan's), which moves to `done` (note `finished the epic`) in the same transaction |

A `kind` is a kebab-case word that the runner starts (one of `kinds`, never `review`, `silent`, a kind main-only
in the project or one an `extra_writable` entry applies to) and a `model` a known model name. `plan_add` refuses a `project`
headwork does not run, `plan_add` and `plan_edit` refuse a brief holding a `Writes:` line, and
`plan_add` and `plan_depend` refuse the epic itself as a dependency of its child.

### Guard rows

`BacklogMove::actor_epic` fills `MoveFacts::in_actor_epic` (the item's parent is the explorer's epic) and `is_actor_epic`
(the item is that epic), and `is_epic` says the item is an epic; `open_children` counts an epic's children in `backlog`, `in_progress` or `blocked`,
leaving out, for an explorer's move with its own task, the children linked to that task (section 13). Every explorer
row needs `in_actor_epic`, except one on the epic itself: `in_progress` to `done` while `open_children` is 0 (move kind
`finish`, link ended though the live task is the explorer's own), refused with `ChildrenOpen(n)` otherwise. Any other move
of its epic by the explorer is `NotAllowed`, and an item outside the epic is `OutsideEpic`.

### Task end of an epic

Only `plan_finish` or the user finishes an epic. Which table applies depends on who the ending task is. The epic's
**analyzer** (a move of kind `analyze` linked it, `Store::is_analyzer`) follows `on_analyzer_end` (section 15): `merged` or
`closed`, the epic is blocked `decision` for the user's review, never released to the runner. Any other explorer linked to
the epic (an epic P4 spun up; a **re-plan explorer** is linked to its own re-plan child, not to the epic, so its end
finishes that child by the ordinary table) follows `on_task_end`, which takes the item's kind: for an epic linked to the
ending task, `merged` or `closed`, whatever the outcome, leave it `in_progress` and end the link (`TaskEndEffect::Release`, target
`Unlink`, logged `backlog-moved` with the same `from` and `to`; the guard allows it to headwork only for an epic, `is_epic`,
that is the ending task's own item, `linked_to_actor`), so a later explorer or P5's runner can relink it; `dropped` or `failed` block it as `task_lost`, as
any item, even when the task had merged pull requests. `Store::record_partial_outcome` skips epics: an explorer's `done`
with `partial` never blocks its epic.

### Plan notes file

The file on the brief's `Writes:` line, always `<home>/ideas/<id>-<words>.md` (a legacy epic keeps its `<home>/epics/` file), so
the home grant lets the explorer write it (`explore-write`); it is never committed or pushed. It holds the goal, the children in order with why, the dependency
graph and open questions; the explorer sends it with `SendUserFile` and reports
`finished: plan <path>, N children`.

## 13. The epic runner (P5)

Design: `S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`, section 2 (lifecycle steps 3 to 5) and the churn cap of
section 10. Decisions: `docs/decisions/2026-11-28-epic-runner.md`. Migration 0034 adds `epic_replans` and
`epic_churn_blocks`.

### Where it runs

`spawn::pump` is `pump_queue` (the queue, as before), then `ops::items::run` (the item runner, section 17), then
`ops::epic::run`, so every caller of `pump` runs it: the tick's `queue` stage, a close's finish, `headwork queue`, resume
and the console. An epic the item runner starts gets its children in the same pass. A spawn (`spawn_shaped`)
calls only `pump_queue`, so the runner's own spawns never re-enter it. It does nothing while the machine is not in `normal`
mode, and its starts come back as `Pumped` lines like any queued start. An error never fails the pump: it is logged as
`epic-runner-error` (`epic`, `child` when known, `error`), the same error of an epic only once until a pass of that epic
goes through without one, which logs `epic-runner-ok`; an error of the pass itself carries a null `epic`, and so does the
`epic-runner-ok` of the next whole pass. The tick stage `epics` keeps the standing finding `epic-runner-error` (key
`epic-runner-error:<epic>`, or `epic-runner-error:pass` for the pass, with a notice) while the newest runner status is an
error; error texts in the events and the notice are cut to one line of at most 300 characters (`block_note_from_error`).
The finding stands only for errors that repeat across passes: a one-shot spawn failure is followed by a clean pass, and
shows as the child's `task_lost` block (in the digest) and in the event log.

A child the runner skipped (`epic-child-skipped`, once per child) and an item a live task has held for a day
(`item-held`) no longer stay in the event log alone. While the item is open with no live worker task (and, for a skipped
child, its epic is in progress) the tick stage `epics` keeps the standing finding `epic-child-stalled:<item>` or
`item-held-long:<item>` with a notice; `epic-child-stalled` is a failure kind, so it pushes under `[notify] push = "failures"`.
Both show in the "Needs you" digest at once, with the item, the reason and the next step, and the finding is swept when the
item starts, ends or leaves the epic. The ticket view carries the reason as `stalled`, and the ticket page shows Start for
it (`POST /api/items/<id>/start`, which starts a skipped child from its stored plan).

### What starts

For each epic `in_progress`, in id order, the runner first reconciles stale claims (below), then `Store::epic_facts`
gathers the facts and the pure `core::backlog::epic_step` decides:

| Facts | Step |
|---|---|
| a live explorer of the epic (a live task whose `epic_id` is the epic: its spun-up explorer or a re-plan child; or the live task linked to the epic), or an `explore` child `in_progress` (claimed, its task perhaps not created yet) | hold: nothing starts, no re-plan fires; running children keep running |
| an `explore` child (a re-plan, or a planned exploration) blocked `task_lost` or `partial` (checked after hold, before any trigger) | the epic is blocked `decision` with the note `re-plan #<child> could not run: <its note>; fix its brief (backlog_edit) and unblock #<child>, or cancel it, then unblock #<epic>` (at most 300 characters; the child's own note is cut first) and `epic-replan-lost` (`epic`, `child`, `note`) is logged; no re-plan is added and nothing is retried. Unblocking the epic while the child still stands blocks it again at the next pass with the same note |
| a re-plan trigger (below) and `max_replans` re-plans already counted | churn: the epic is blocked `decision` |
| a re-plan trigger, and a re-plan child could never start (`child_refusal` refuses kind `explore` in the epic's project: main-only there, or an `extra_writable` entry covers it) | the epic is blocked `decision` with the note `re-plan cannot start: <reason>` and `epic-replan-refused` is logged; no child is added, and the digest shows the block |
| a re-plan trigger | a re-plan child is added and started in the same pass |
| a ready `explore` child not yet counted toward the churn cap, with `max_replans` re-plans counted | churn: the epic is blocked `decision`, so a chain of planned explorers is capped too |
| a ready `explore` child | it starts alone |
| otherwise | ready children start in export order while fewer than the cap of the child's own project (`epic_max_parallel`, else `max_parallel`) non-`explore` children of the epic are `in_progress` |

A child is ready when it is in `backlog` (so every dependency is done: one open, cancelled or paused blocks it `depends`,
`dep_cancelled` or `dep_paused`), owned by an agent (a child the user owns is theirs to do) and past its `not_before` (that day counts).
The runner starts a ready child in any project headwork runs, the epic's or another, and of a task kind it starts in that
project: one of
`kinds` (default `["code", "explore"]`, any layer; the config is refused without `explore`, the kind of every
re-plan), and never `review` or `silent`, a kind main-only in that project, or one an entry of its `extra_writable` applies
to, even when listed: an entry with no `kinds` applies to every kind, so the runner starts nothing in such a project. An
explorer's plan alone is no go for widening what a worker may do. One pure rule, `core::backlog::child_refusal`, decides it
for the runner and for `plan_add` and `plan_edit`, which refuse such a child with the same reason. Any other ready child is
skipped and logged once per child as `epic-child-skipped` with the reason. A child of another project than its epic's runs
on its own repository's default branch: a dependency of it never waits for the epic. `max_parallel` (default 3, 0 for no limit) counts children of every task kind but `explore`, including a child whose
task waits in `queued`. A pass starts at most the constant `many_sessions` (20) minus the sessions live at
its start: the room is shared by every epic of the pass and lowered only by a start that leaves a task holding its child;
when it leaves no room for a ready child the pass logs `epic-held` (reason `many-sessions`) once. Worker caps and gates
apply as for any spawn.

### A start: claim, spawn, link

`Store::claim_epic_child` reads the child again in an immediate transaction and moves it from `backlog` to `in_progress`
with no task, as headwork through the guard, only while its epic is `in_progress`, no `explore` child of it is
`in_progress`, and, for a child that is not `explore`, `max_parallel` holds. A second runner in another process (a tick, a
close's finish) waits for the first and then finds the child `in_progress` and skips it. The claim of an `explore` child
that no trigger added (an explorer planned it) records an `epic_replans` row with no cause, so it counts toward the churn
cap. Then the ordinary `spawn` runs and the task is linked (`Relink`, allowed to headwork while no live task holds the
item).

A spawn can return an error after its task row exists (a later step of `spawn_shaped` failed). The runner finds that task by
the name it chose and links the child to it only when the task is whole: its brief file written and, for an explore task,
its epic recorded; then the task's lifecycle settles it. A half-made task is dropped through the store's own transition, so
it never starts. With such a task, no row or a task already over (`failed`), the child is blocked `task_lost` with the
error as its note (one line, at most 300 characters), which is a re-plan trigger. When the spawn was refused because the brief
names a user-only command (`GoRefusal::NotMainOnly`), the note instead says `#<id>'s brief names `<pattern>`, a user-only
command; edit the brief (console backlog_edit) to forbid ("never run `<pattern>`") or drop it, then unblock #<id>`. The spawn error is logged in `epic-runner-error` with the child either
way, and a link or block that fails is logged with it and left to the reconcile.

**Reconcile.** Before its step, each pass settles every child of the epic headwork claimed more than ten minutes ago (the
newest move into `in_progress` was headwork's) that still has no task: a crash, a killed tick or a failed link between
claim and link. It is linked to the live task with exactly the name the runner gives it (`child_slug`, or that slug with
the runner's `-<number>` suffix, case-sensitive; a longer slug a user chose does not match), or blocked `task_lost` with the
note `claimed but never linked`. A child a user
moved to `in_progress` by hand is left alone, and only the newest move into `in_progress` counts.

The spawn: project the child's; kind its `task_kind`, else `code`; model, review, close, effort and merge the planned ones,
else the flag table's (`core::flags::defaults`; a planned review is decided by `judged`, reason `planned by the epic
explorer`); main-only from the kind; slug
`e<epic>-<child>-<topic words>` (`core::backlog::child_slug`, then `-2`, `-3`). The brief is the stored one, else one made
from the child's text and notes and the epic's text (`core::backlog::child_brief`). The runner alone chooses a child's write
grant (`core::backlog::runner_brief`): every `Writes:` line of the brief is dropped (`plan_add` and `plan_edit` refuse one
already), and an `explore` child, spawned with `epic` set so it is an epic explorer with the `plan_*` tools, gets one
`Writes:` line naming the epic's plan notes file; any other child gets none.

### Re-plans

With no live explorer and no `explore` child holding the triggers (one that can actually start: ready in `backlog`, owned
by an agent, past `not_before`, with no refusal; or `in_progress`: `core::backlog::holds_triggers`, which the store's recheck
calls too), the step looks for a trigger, in this order:

1. children blocked `task_lost`, `partial` or `dep_cancelled` whose block caused no re-plan yet (an `explore` child blocked
   `task_lost` or `partial` is no cause: it blocks the epic, `core::backlog::lost_explore_child`; the store's recheck refuses
   a re-plan while one stands; an `explore` child blocked `dep_cancelled` is a cause): the cause is the id of the
   `backlog-moved` event into that block, kept in `epic_replans.cause_event` with the child in `cause_item`, so an unchanged
   block triggers once and a child blocked again later triggers again. An `explore` child that can never start (the
   user's, refused, not yet due, or blocked) holds nothing;
2. no open child at all: "plan complete?".

`Store::add_epic_replan` adds, in one immediate transaction that checks again that the epic is in progress and no `explore`
child holds the triggers, a child (actor headwork) of kind `explore` with text `Re-plan: <reason>` (`#12 task_lost, #14
partial` or `plan complete?`) and a generated brief (`core::backlog::replan_brief`: the epic, the reason, each cause with
its note, the plan notes file on a `Writes:` line), one `epic_replans` row per cause (or one with no cause), and logs
`epic-replan`. The runner then starts it in the same pass. A re-plan explorer may `plan_finish` the epic: the child linked
to the acting explorer's own task does not count among the open children (`Store::backlog_open_children_except`, and the
guard's `open_children` fact), and `Store::finish_epic_with_own_child` moves it to `done` (note `finished the epic`, by
headwork) in the same transaction as the epic, so a done epic never keeps an open child its explorer's later end could
block. An explicit re-plan needs nothing new: an explorer adds an
`explore` child whose `after` names the children to look at, and the runner spawns it as an epic explorer once they are
done.

A paused child is no re-plan cause and is never started, but an open paused child keeps the epic from finishing (section 10, Paused).

### The churn cap

`epic_replans` rows count (one per re-plan child, and one per planned `explore` child the runner started) until they are
cleared. When a trigger fires while the epic already has `max_replans` (default 5, 0 for no limit) counted
re-plans, `Store::block_epic_churn` blocks the epic `decision` with the note `epic-churn: <n> re-plans` (a guard row:
headwork may block an `in_progress` epic, and only an epic, for `decision`), records the id of that move's own
`backlog-moved` event in `epic_churn_blocks` (always, in the same transaction), clears its rows (`cleared_at`; they still record which blocks caused a re-plan) and logs
`epic-churn`. The digest lists the block, and the tick stage `epics` keeps the standing finding `epic-churn` with a notice
while the epic's current block is a recorded churn block (`Store::epic_churn_blocked`); the note is never parsed, so a block
by hand with a similar note raises nothing. When the user unblocks it, the epic is `in_progress` with a fresh count, and a
trigger still standing fires a re-plan at the next pass.

## 14. Park and resume on statuses (P6)

Phase P6 of the workflow proposal (section 5). Park changes no item status; resume settles the backlog once the machine is
back to normal (`ops/resume_backlog.rs`, pure decisions in `core/src/backlog/resume.rs`). No store migration: the
`respawns` column came with migration 0032.

### Park

The park notice (a session's recap request) ends with one sentence naming every item in progress with
its task and state, so its recap is shaped by the work; the mechanical recap gains a `## Backlog in progress` section. The
notice lists at most 20 items, then "and N more"; when the store cannot be read it says so, with the error, instead of
leaving the sentence out. (The orchestrator's own notice and recap went with it on 2026-12-08.)

### Resume

Resume handles items in progress only; a paused or `dep_paused` item is never respawned, relinked or blocked `task_lost` (section 10, Paused).

1. In the restore loop, a parked or interrupted task whose linked items are all done or cancelled (the work is over) is
   dropped through the checked drop and closed instead of restored (`TaskOutcome::Dropped`, event `drop-reason`); a close
   that does not finish is named in the reason. A refused drop resumes the task as usual and is listed under `Errors` in
   `## Backlog` ("task X: its item #N ended while parked, but the drop was refused: ...; resumed").
2. The summary is written and `finish_resume` puts the machine back to `normal`, since spawns need it.
3. Every item in progress, epics aside (`resume_action`): a live linked task lists it as back in progress (with what
   became of the task at this resume); no live task blocks it `task_lost` as headwork (note `no live task at resume
   (task X is failed)`). An item with no link at all is left in progress, child or not: the user may have started it by
   hand, and the runner's claim reconcile settles a stale epic claim. An error reading one item is listed under `Errors`
   and the others go on.
4. Every item blocked `task_lost` since the park began (`Store::event_mark_before` the park's `started_at`, whenever the
   current park has not been resumed, even when an earlier resume failed half-way and left the machine `resuming`; since
   this resume began when there is no such park; `Store::items_lost_since`, by the item's newest block `backlog-moved`
   event) follows decision D3: an epic child, or an
   item with a stored brief, whose `respawns` is 0 is respawned once, unless its lost task was dropped on purpose, by the user
   (the cause is the recorded drop, `Store::task_was_dropped`, an event of the task's transition to
   `dropped`, not the task's state now: a drop moves on to closing and closed): it then stays blocked, is listed as "its task was dropped on purpose; not
   respawned" and keeps its `respawns`. A respawn covers a task that failed, or one that ended otherwise and was blocked
   by step 3. The brief is the child's runner brief or the stored
   one, with `## Before the restart` appended (the old task's handoff file and newest recap); the task is spawned through
   `spawn_linked` (a `Respawn` move), and `Store::count_respawn` adds one to `respawns` and logs `backlog-respawned`
   (`item`, `old_task`, `task`). A spawn that fails after its task row exists drops that row and still counts, so a failure
   never retries forever; the spawn error stays the reported error, and a failure of the clean-up (finding or dropping the
   row, counting) is appended to it. A `count_respawn` failure after a started respawn does not make it "failed": it is
   listed as respawned and the count error goes under `Errors`. An epic child whose block the epic runner already
   re-planned (an `epic_replans` row for the child and its newest block event, `Store::block_replanned_now`) is not
   respawned and is listed as "re-planned by the epic runner". A plain item without a brief stays blocked as "needs a respawn"; one already respawned is
   "respawn spent" (in an epic the runner then re-plans, outside one the digest lists it).
5. The queue and the epic runner run once, so children whose dependencies finished during the park start.
6. `## Backlog` is appended to `recaps/park-<id>.md` (or `crash-<stamp>.md`): back in progress, respawned, still blocked
   (with the note and why no task was started), started by the runner, dropped because the item ended, and errors. Nothing in this step fails the resume; errors are listed in the section,
   and a failed append is logged as `resume-summary-error` while the resume goes on all the same.
   `ResumeReport.backlog` carries the same lists.

The user reads `## Backlog` after a resume and starts a "needs a respawn" item only by their own word (`backlog retry`). Respawn applies at resume only; a task lost during normal running keeps its `task_lost` block (and its
epic's re-plan) as before (`docs/decisions/2026-11-28-resume-respawn.md`).

The request of a respawned plain item and of a runner child is built by one function (`planned_request` in
`ops/epic/runner.rs`): the planned kind, model and review level over the fallbacks (a child's defaults; a plain item's
old task), one flag decision for a planned review (`planned by the epic explorer`) and a free slug.

## 15. Ideas and analysis (idea flow F1, F2)

Design: `S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`, sections 2, 3, 6 and 11, with the user's answers at its
end (Q1: every idea goes through Analyze first; Q5: no limit on analyzers, no `[analysis]` config key, superseded on 2026-12-08
by the analysis runner's `[dispatch] max_analyzers`, default 1, section 17a). Decisions:
`docs/decisions/2026-11-29-idea-flow-f1.md` and `docs/decisions/2026-11-29-idea-flow-f2.md`. No store migration: every fact
below is a column that exists or an event the store already logs.

### Stages and their stored facts

| Stage | Stored as |
|---|---|
| Idea | `backlog`, never analyzed: no `backlog-moved` event of kind `analysis` names it |
| Analyze | `in_progress`, linked to its analyzer by a move of kind `analyze` (`MoveVia::Analyze`); the analyzer's `tasks.epic_id` is the item |
| Review | `blocked` (`decision`, note `analysis ready: task <name> ended` after a forced close), moved there by a move of kind `analysis`. `analysis_finish` passes through it (note `analysis ready: <verdict>, <pick>`) and carries out the pick in the same transaction, so an item with an outcome never waits here (only a `reject` with no park does) |
| Ready (parked) | `backlog`, analyzed: moved back by a move of kind `later` (the user's later, or a Park at the grill right after the analysis block), or analyzed before and reopened |
| Dropped | `cancelled`, analyzed, done note `dropped at the grill`: a Drop at the grill, cancelled right after the analysis block (an epic with its open children) |
| Started | `in_progress`, linked to the task spawned from the stored plan, or (an epic) run by the epic runner: after the user's start from Review, or a Go at the grill right after the analysis block (backlog #387) |

A planned add skips the analyzer: the console tier's `backlog_add` (`start` `go` is the default; with no `brief` the item's own stands in) stores the item, its plan and a move of kind
`analysis` (`MoveVia::DeskPlan`, reason `planned with the user at the desk`) in one transaction, so the item is analyzed
from its first moment (`docs/decisions/2026-12-19-planned-add-tool.md`). A refused go leaves an idea with the brief as its
`plan.brief`.

An item is **analyzed** (`Store::item_analyzed`, the guard fact `MoveFacts::analyzed`) when a `backlog-moved` event of kind
`analysis` was ever logged for it, when it has a parent (an epic's child: its epic's plan is its analysis), or when it is the
user's own (`For you`: it is never analyzed, and the user starts it to say they work on it). Analyzed stays true for good:
the event stays in the log, so a later, a text edit, a cancel and a reopen all keep it.

### Stages (idea flow F6)

The board's columns map onto the rows above: Analyze (the items under their analyzer and the head of the analysis runner's queue), To Do (the items with a go, and the planned children of a started epic or one with a go), In progress (
queued, working, pull request open, merged and closing), Needs you (blocked `decision` and the other blocks that wait on the user and can be acted on from the page),
On hold (blocks that wait on something else, parked and task-less items) and Paused (paused and `dep_paused`); an open item with no go is an idea, listed in the
Backlog tab and no card; Done leaves the board. Ideas are started by the user's word (the console or `headwork backlog`) or, once analyzed, by default (`docs/decisions/2026-12-13-analysis-go-by-default.md`); since 2026-12-08 the analysis runner (section 17a) analyzes each new agent idea by itself, one at a time. The analyzer itself pushes
the user when it asks a scoping question (below), so nothing else pushes when `analysis_finish` lands.

### Why a move is made: `MoveVia`

`BacklogMove::via` (builder `with_via`, default `Plain`) reaches the guard as `MoveFacts::via`:

| `via` | Made by |
|---|---|
| `plain` | a move on its own: the CLI, the tools |
| `spawn` | a spawn that links a task in the same operation: `spawn --backlog`, the MCP `spawn` with `backlog`, a resume respawn, a start from the stored plan |
| `analyze` | `backlog analyze`: the analyzer's spawn and link |
| `analysis` | the analysis is ready: the analyzer's `analysis_finish`, or headwork at the analyzer's end (a forced close) |
| `grill` | the analyzer's `analysis_finish` carries out the user's Go, Park or Drop right after its own analysis block |

### Guard rows

| From | To | Who | Kind |
|---|---|---|---|
| `backlog`; `blocked` (`decision`, `task_lost`, `partial`) | `in_progress` with `via analyze` | user; refused with `TaskWorks` while a live task is linked, `NoProject`, `Dependencies` as a start | `analyze` (links the analyzer) |
| `backlog`, never analyzed | `in_progress` with `via analyze` | headwork: the analysis runner (section 17a); an analyzed item and a re-analysis from a block are `NotAllowed` to it; `TaskWorks`, `NoProject`, `Dependencies` as above | `analyze` |
| `backlog` (never analyzed) | `in_progress` with `via plain` | user: refused, `NotAnalyzed` ("it was never analyzed: run `backlog analyze` first, or spawn a task for it with `spawn --backlog`") | |
| `backlog` | `in_progress` with `via spawn`, or by headwork | as section 10 | `start` |
| `in_progress` | `blocked` (`decision`) with `via analysis` | headwork when the ending task is the one linked to it (`linked_to_actor`), the analyzer on its own item (`analysis_finish`) | `analysis` (ends the link) |
| `blocked` (`decision` or `event`; for an epic only a `decision` block by its analysis, `MoveFacts::analysis_block`, `Store::analysis_blocked`) | `backlog` | user; refused with `TaskWorks` while a live task is linked; `task_lost` and `partial` are `NotAllowed` | `later` (ends the link) |
| `blocked` (`decision`) by its own analysis (`analysis_block`, and the block's move names the acting task: `MoveFacts::made_analysis_block`) | `backlog` with `via grill` | the analyzer (`Worker`), a Park at the grill; refused with `TaskWorks` while a live task is linked | `later` |
| the same | back to its status before the block (`unblock`, `in_progress`) with `via grill` | the analyzer (`Worker`), a Go at the grill, unless the acting task's newest pick on the item since its analyze move is Park or Drop, or a park request was logged in that window (`MoveFacts::go_default`, read from the `analysis-picked` and `analysis-park-requested` events in the move's own transaction), else `ParkRequested`; `TaskWorks` as above | `unblock` |
| the same | `cancelled` with `via grill` | the analyzer (`Worker`), a Drop at the grill, with a reason that is not empty (`ReasonRequired`); `TaskWorks` as above | `cancel` |
| a child of an epic in an analysis block the acting task made (`MoveFacts::in_grilled_epic`), open with no live task (`drop_cancels_child`) | `cancelled` with `via grill` | the analyzer (`Worker`), its epic's Drop at the grill, with a reason (`ReasonRequired`); an open child a live task works on is `TaskWorks`, a done or cancelled one `NotAllowed` | `cancel` |

Any other actor or starting status with `via analyze` is `NotAllowed`, and so is a block with `via analysis` that is not
`in_progress` to `decision` by the linked analyzer, and any move `via grill` but the four rows above (another actor,
another target, another block, another task's block: `NotLinked`). The analysis block ends the link, so the grill rows
skip the worker's `NotLinked` check on the link and read `made_analysis_block` instead, which the store takes from the
block's own `backlog-moved` event (its `task`). headwork blocks a plain item `decision` only this way; an epic keeps the
runner's churn row (section 13). The relink and respawn rows of section 10 are unchanged: a bare respawn of an item
blocked `task_lost` or `partial` still passes. The analysis block and a later end the link, so an analyzer's later end
(merged, then closed) finds no linked item and never moves it again.

### The analyzer

`backlog analyze <id>... [--note N]` (and the console's `backlog_analyze`) analyze each item on its own
(`ops::backlog::analyze`); one refusal does not stop the others, and each result names the spawned task and the plan file,
or the refusal. Refused before anything moves: an item of an epic (`#N belongs to epic #P's plan`), the user's own item
(`For you`) and an item of a project headwork does not run; then the guard (`via analyze`, checked before the spawn and made after it). A `note` (a re-analysis,
the user's words) is quoted in the brief and appended to the item as a note line once the analyzer is spawned, so a refused
item keeps its notes.

The analyzer is an `explore` task (the kind's model and silent close), slug `a<id>-<topic words>` (`idea-<id>-` before 2026-12-19)
(`core::backlog::analysis_slug`, `-2`, `-3`, ... when taken), `tasks.epic_id` = the item (`Store::set_task_epic` takes any
item that has no parent), spawned through `ops::epic::spawn_with_brief` (the brief file in `<home>/incoming`, removed after
the spawn, then `spawn_linked`). Its brief (`core::backlog::analysis_brief`) has the goal line `Analyze backlog item #<id>
(<project>): <text>`, the item's notes, the user's words, a `Writes:` line naming the plan file
`<home>/ideas/<id>-<topic words>.md`, with or without a `brief_writable` root (`ops::epic::IDEAS_DIR`,
`notes_file`, `plan_file_name`), and says: analysis
only, read only on code; a previous analysis may be in the file (update it); `analysis_finish` writes the fixed headings
and the analyzer writes free sections; one task: `analysis_brief`; several: `analysis_split`, then `plan_add` and
`plan_depend`, never `plan_finish`; not worth doing: verdict `reject`; then the scoping questions (below), `analysis_finish`, `SendUserFile` of the finished file, `done` (refused before `analysis_finish`); no `Backlog` or `Close` ask.

**Stored first.** The store is the source of truth for an analysis; the plan file is its draft. `analysis_finish` renders the
file, then stores it as the item's `plan` output (title `Analysis plan`) with the fixed fields in its `meta`: `summary`, `verdict`
(the line, e.g. `epic: 3 children`), `estimate`, `questions`, `answers`, `pick` and `children` (`{id, title}`). The plan file is always
`<home>/ideas/<id>-<words>.md` (`docs/decisions/2026-12-11-analysis-file-always-in-home.md`): nothing is exported, committed or pushed, and
`brief_writable` only adds an export folder for `item_output_add` outputs and the explorers' report paths.
`previous_digest` (the re-analysis brief), `plan_view` and `spawn_planned` read `meta` first and parse the
headings of the output or the file for an output stored before. A started task's brief names the item and the output id (`docs/decisions/2026-12-06-analysis-stored-first.md`).

An analyzer is told from a P4 epic explorer (which also records its epic on its task) by the event that linked it: a
`backlog-moved` of kind `analyze` with `task` = the analyzer (`Store::is_analyzer`). The `plan_*` tools reach only an
explorer whose recorded item is an epic (`ops::epic::explored_epic`), so an analyzer of a plain item never sees them until
`analysis_split` and `plan_finish` never finishes a plain item. An analyzer's rules get the section `## You analyze an idea`
of `rules/explorer.md` instead of the report and epic sections, before and after the split (`Card::analyzer`).

### The analyzer's tools (F2)

`ANALYSIS_TOOLS` (`ops/mcp.rs`, worker role) are listed for every analyzer (`ops::analysis::Analyzer::of`: an explorer whose
recorded item it was linked to by a move of kind `analyze`), and each call is checked against the item: it acts only while
the item is under analysis, `in_progress` and linked to the calling task; otherwise it is refused naming the item's status
(an analysis block: "its analysis is already finished and waits for the user's review"). Any other task is refused ("an
analyzer's tool").

| Tool | What it does |
|---|---|
| `analysis_brief` `{brief, kind?, model?, review?, merge?, close?, effort?}` | stores a plain item's plan for a single-task verdict through the same edit as `plan_edit` (`edit_for`, the analyzer's task on the event), under `plan_add`'s field checks (`PlanFields::checked_as`: no `Writes:` line, the kind a slug) and the spawn's user-only check (`check_go` on the brief, the planned kind, the item's project and no allow-asks: a brief that names a user-only command for a kind that is not main-only, other than `explore`, is refused, so the analyzer forbids the name or drops it; `plan_add` and `plan_edit` run it too and, for an epic child, advise only forbidding or dropping the name, since the runner never starts a main-only kind), but not the epic runner's
kind policy: any kind the item's start spawns passes (`ops::backlog::planned_item_project`, shared with `spawn_planned`; a
main-only kind runs in the main checkout, `kinds` does not apply); kind `code` when absent. Refused for an epic ("plan its children with `plan_add`") |
| `analysis_split` `{}` | `Store::make_epic`: the item becomes an epic once and never back; a stored brief stays. The `plan_*` tools reach the analyzer from then on |
| `analysis_finish` `{summary, verdict, estimate, questions?, park?}` | checks the report (`core::backlog::AnalysisReport`: summary and estimate not empty, at most 5 questions left for later, none empty, no `## ` line) and the verdict (`check_verdict`), resolves the outcome (recorded pick, park request, optional `park` words, else Go; a `reject` with none stays in Review), refuses Go with verdict `reject`, writes the plan file (with `## Answers`), then in one transaction (`Store::finish_analysis`) cancels an epic's open children for a Drop, blocks the item `decision` with the note `analysis ready: <verdict line>, <pick>` by a `Worker` move `via analysis` and, for Go, unblocks it to `in_progress`, for Park, moves it to `backlog` (`later`) or, for Drop, cancels it (reason `dropped at the grill`), all `via grill`; exports; and after a Go starts it as the user's start from Review does (below). Returns the item, the verdict line, the plan file, the pick, the new status, `spawned` after a Go of a plain item, `spawn_failed` when its spawn failed, and `next` (where the item went, then "commit and push the plan file, send the finished plan file again with SendUserFile, then call `done`") |

Verdict checks (`core::backlog::check_verdict` on the item's kind, whether a brief that is not empty is stored, and its
children not cancelled): `single` needs a plain item with a stored brief ("call `analysis_brief` first"; an epic: "it is an
epic: verdict `epic` or `reject`"), `epic` needs an epic ("call `analysis_split` first") with at least one child not
cancelled ("add children with `plan_add`"), `reject` always fits. The verdict line is `single`, `epic: N children` or
`reject`.

The plan file is the last path on a `Writes:` line of the analyzer's own brief (`tasks.brief_path`), the line headwork
appended (an item note quoted above it may start with `writes:`), else
`ops::epic::analysis_path`. `core::backlog::render_plan` keeps any text before the first `## ` line (a `# title`), then writes
`## Summary`, `## Verdict`, `## Estimate`, `## Questions` (a numbered list, or `none`) and `## Answers` (below) in that
order, then every other `## ` section of the file in its order; older copies of the five (headings matched without regard
to case) are dropped, and rendering its own output again changes nothing. The file is written before the moves, which are
all or nothing, so a retry after a failed move is harmless.

### The grill

Before `analysis_finish` the analyzer sends the draft plan file with `SendUserFile`, researches until it has an opinion, and
puts every open choice to the user as proposals rounds until none is open (`proposals`, "Proposals at the grill" below; the
file with `SendUserFile`, a `PushNotification` (the guard rule `ask-push` counts a push within 600 s), every returned question in
`AskUserQuestion` headed `Proposals`). `implement` means finish now, `accept` with nothing open too; a typed `park` or `drop` is the pick; any
pushback keeps the analysis going. The accepted decisions go into the `analysis_brief` or the children's briefs. It
asks no final `Go` question (backlog #679, `docs/decisions/2026-12-13-analysis-go-by-default.md`, which supersedes the
`Go` ask of `docs/decisions/2026-12-03-analyzer-grill.md`): a finished analysis starts the item by default. After
`analysis_finish` it sends the finished plan file again with `SendUserFile`.

The outcome of `analysis_finish`, in order: the user's recorded pick (Go, Park or Drop, from an older analyzer's `Go` ask,
which the hook still records), else a park request, else the analyzer's `park` argument, else Go. A park request is the
event `analysis-park-requested` `{item}` on the analyzer's task, logged by the user's `backlog later` on an item under
analysis with its analyzer live (reply "parked when its analysis finishes") or by `backlog analyze --park` (console
`backlog_analyze` with `park: true`) right after the analyze move links the analyzer. `park` is the user's words, quoted and
not empty, from the item text, a note, the `analyze` note or what the user typed in the pane; the analyzer logs it as an
`analysis-picked` Park with `by: analyzer` and the words. A `reject` with none of them stays in Review (blocked `decision`,
note `analysis ready: reject`, nothing moved after the block; `digest` lists it), unless the user's newest proposals reading accepted
all and asked to go: then the item ends `done` (note `analysis ready: reject, done`, a move `via grill`), so its `depends` dependents
start. A recorded Go with `reject` is refused. `follow_ups` (`{item, note}`) on `analysis_finish` carry the accepted proposals that
act on other open items: each is stored as a `decision` output `Follow-up from an accepted analysis (#<item>)` on that item, and is
refused without an accepted round (`docs/decisions/2026-12-21-accepted-reject-done.md`).
Drop is the user's alone (`backlog cancel`). `## Answers` and the plan output's `meta` (`pick`, `pick_how`) say how the
outcome came about: `Pick: go (default)`, `Pick: park ("<words>", the analyzer)`, `Pick: park (requested by the user)`,
`Pick: park` for an answered ask.

The answers are stored from the hook, the user's real picks, never the agent's claim. The `PostToolUse` hook of an
`AskUserQuestion` by an analyzer whose item is under analysis (`ops::analysis::record_grill`) logs, in one transaction
(`Store::record_grill_ask`):

- `analysis-answered` `{item, answers: [{header, question, answer}]}` for every question that got an answer (a typed
  answer counts too);
- `analysis-picked` `{item, pick}` when the question headed `Go` (trimmed, without regard to case) was answered. `pick` is
  set only when the question is the grill's (`core::backlog::GoQuestion`: single-select, exactly three options naming Go,
  Park and Drop once each, every label exactly its word, optionally followed by ` (Recommended)`, without regard to case:
  `GrillPick::from_label`) and exactly one of them was picked; typed text, two picks or other options (`Drop later`) log
  `pick` null, which clears an earlier pick.

Then it rebuilds the item's `decision` output `The user's answers` (`ops::analysis::ANSWERS_OUTPUT_TITLE`) from the events:
the same text as the plan's `## Answers` (`core::backlog::render_answers`). It is stored with `Replaces::SameTitle`
(`Store::add_output_replacing`), so it replaces its older copy, which no other decision does. The events are the source of
truth: the output and the plan section are renderings of them, and an output that failed to store is rebuilt at the next
ask.

`Store::grill_replies`, `Store::grill_pick` (the newest `analysis-picked`, null read as none) and `Store::park_requested`
read only events after the newest move of kind `analyze` that linked the task, so a re-analysis starts clean. No store migration. `analysis_finish`
writes `## Answers` from the stored answers: a numbered list `N. <question> — <answer>` (an em dash between spaces,
`core::backlog::ANSWER_SEPARATOR`) without the `Go` question, or `none`, then `Pick: <go|park|drop>` with how it came about. Go with verdict
`reject` is refused ("the user picked Go: change the verdict to single or epic, or ask again"). The pick decides what
follows the analysis block, all in one transaction (`Store::finish_analysis`: the block, then an epic's children, then
the pick's move):

| Pick | The item |
|---|---|
| Go | started (backlog #387, `docs/decisions/2026-12-04-auto-start-after-go.md`): unblocked back to `in_progress` by the analyzer's grill row `via grill`, which the guard allows unless the user parked it (`go_default`). After the commit headwork (`Actor::Hook`, since a worker links no task but its own) starts it through the helper the user's start from Review uses (`ops::backlog::start_analyzed`): a plain item spawns its task from its stored plan (`spawn_planned`: the plan's flags over the flag table, linked `via spawn`). An epic is only moved: the epic runner holds while a live task records the epic (`explorer_live`), so its children start at the queue pump after the analyzer's `done`. A spawn that fails after the move is said in `spawn_failed` and `next` and never fails the call: a plain item is blocked `task_lost` with the refusal as its note, never left `in_progress` with no task |
| Park | back in the `backlog`, analyzed, by a `later` move `via grill` |
| Drop | `cancelled` with the reason `dropped at the grill`, by a cancel `via grill`. Before it, each child of an epic that `core::backlog::drop_cancels_child` takes (open: in the backlog, in progress or blocked, and no live task works on it) is cancelled with the same reason by the analyzer's own grill row (`BacklogActor::Worker` `via grill` with its task, the fact `in_grilled_epic`: the child of an epic in an analysis block that task made); a done or cancelled child stays as it is, an open one a live task works on stays open, and `next` says how many were cancelled and how many stay open. A Drop is reversible: `headwork backlog reopen` |

The guard rule `worker-hook-cli` (`core/src/guard/hook_cli.rs`) refuses a parsed `headwork hook ...` (help and version
aside) in a worker's or explorer's shell: hooks run from the plugin's `hooks.json`, so a hook run by hand could only forge
an answer. It is enforced since backlog #458 (the user's decision of 2026-12-04, replacing that day's earlier choice to
keep it shadow). The guards stop mistakes, not an adversary running as the same OS user: such a worker could also write
`state.db` directly or hide the call from any command-string parser, and a forged Drop is undone with `backlog reopen`.

`plan_finish` is refused for an analyzer while its item is under analysis ("an analyzer never finishes the plan: the user
reviews it"), and so is `item_block` on that item (the block for review is `analysis_finish`'s).

The lifecycle guard `analysis-unfinished` (`Refusal::AnalysisUnfinished`, the fact `analysis_unfinished` of `FinishFacts`
and `CloseFacts`, from `ops::analysis::unfinished`: the task is the analyzer of an item linked to it that is `in_progress`,
`Store::analysis_unfinished`, and the plugin is loaded, `launch::plugin_loaded`) refuses the analyzer's own `done` and
`headwork close <name>` (`ops::close::own_steps`) and the tick's merged-grace close until `analysis_finish` blocked the
item. There is no `partial` escape. The merged-grace case never holds in practice, since a merge already blocks the item
(below). A force close or a drop by the user stays unguarded, and the analyzer's end then puts the item
in Review, or blocks it `task_lost` for a re-analysis, as below. Without the plugin a session has no MCP tools, so no
`analysis_finish`: the guard does not hold there, the analyzer closes with `headwork close` and its end puts the item in
Review. Its rules, baked into the brief at the spawn, are already the analyzer's section: the spawn request carries
`Explored::Analysis` (`ops::spawn::SpawnRequest::epic`), because the analyze move links the task only after the spawn.

#### Proposals at the grill

An analyzer puts its open choices to the user as rounds of numbered proposals (since backlog #736 its rules and brief say so; the `proposals`
tool, `docs/internals.md`, "Proposals"; `docs/decisions/2026-12-13-proposals-tool.md`). The hook records the user's reply to each
round (`ops::proposals::record`):

- a reading with `pick` Park or Drop (the `Park` or `Drop` option, or the typed words) on an analyzer whose item is under analysis is logged as
  `analysis-picked`, the same trusted path as the old `Go` ask's pick, and `finish_analysis` honours it. An `Accept all and implement` reading
  (`go`) is recorded but needs no pick, since Go is the default; it clears an earlier Park or Drop pick;
- the answers output `The user's answers` is rebuilt, and the questions headed `Proposals` are never logged as plain answers;
- `analysis_finish` is refused while the newest round has open proposals ("proposals 4, 5 are still open"), unless its reading
  had `go`, the outcome is a Park or a Drop, or each open one is passed in `questions` for later as `Proposal N: ...`;
- `## Answers` lists the decided proposals (`core::proposals::render_decisions`) before the plain answers
  (`core::backlog::render_answers_decided`), and the plan output's `meta` gains `decisions` (one line each);
- `ops::backlog::spawn_planned` appends a `## Decisions` section (the same lines) to the brief of a plain item's task when its
  analysis recorded any. Epic children are not touched: the analyzer folds the decisions into their briefs.

### Re-analysis

`backlog analyze` of an item whose plan file exists reads it and passes its fixed sections (`core::backlog::previous_digest`)
into the brief (`AnalysisBrief::previous`): a section `## The previous analysis` names the plan file, says the item's stored
brief or its children (`plan_list`) are still there to update, not to add again, and quotes the digest; the user's note is
then titled `## The user's answers and words`.

### The analyzer's end

After `analysis_finish` the item is blocked, parked or cancelled and no longer linked, so the analyzer's end moves it no
more. The table below is
the fallback for an analyzer that ends without it (a forced close, or a merge before the call).

`task_ended` uses `on_analyzer_end` for an in-progress item whose linked ending task is its analyzer: `merged` or
`closed`, whatever the outcome, block it `decision` with the note `analysis ready: task <name> ended`
(`TaskEndEffect::Analyzed`, moved `via analysis`); `dropped` or `failed`, block it `task_lost` as any item. This holds for
plain items and epics alike: an analyzed epic is never released to the epic runner by its analyzer's end, it waits in Review
for the user's start (only `analysis_finish`'s default Go starts it). An analyzer's `done`, `partial` or not, is refused while its item is under analysis
(`analysis-unfinished`), so it never blocks its item `partial`; only an end without `analysis_finish` (a forced close, a
drop, a session without the plugin) reaches this table.

### Review: start, re-analyze, later, cancel

- **Start** of an item in Review is `backlog unblock` (`backlog_unblock`): `ops::backlog::unblock` sees that the newest
  `backlog-moved` into the block is of kind `analysis` (`Store::analysis_blocked`), unblocks the item to `in_progress`,
  then an epic runs the queue pump, so the epic runner starts its ready children, and a plain item spawns its task from its
  stored plan (`ops::backlog::spawn_planned`, a relink with `via spawn`). A spawn that fails after the unblock is said in
  the result (`spawn_failed`), and a plain item is blocked `task_lost` with the refusal as its note
  (`ops::backlog::block_stranded`): `backlog unblock` puts it in `backlog`, where `backlog start` starts it. Any other
  block unblocks as before.
- **Re-analyze** is `backlog analyze` of the item while it is blocked `decision`, `task_lost` or `partial`.
- **Later** is `backlog later <id>` (`backlog_later`): a `decision` or `event` block, an analysis block included, to
  `backlog`, the link ended; refused while a live task is linked and for `task_lost`, `partial` and dependency blocks
  (`docs/decisions/2026-12-11-later-and-unblock-without-task.md`).
- **Cancel** is `backlog cancel`, as before.

`backlog start` (`backlog_start`) on an analyzed item in the backlog (after a later) does the same as a start from Review:
an epic moves to `in_progress` with no explorer (its plan exists) and the pump runs; a plain item spawns from its plan. An
epic's child is refused (`#N belongs to epic #P: its runner starts it once the epic is started`) unless the runner skipped it
(`child_refusal` refuses it: a kind outside `[epics] kinds`, `review`, `silent`, main-only or `extra_writable` in its project) and
an agent owns it: then the user's start spawns its task from its stored plan, linked to it, whatever the epic's state. A plain item spawns
from its stored plan, else (no `analysis_brief` stored) the kind's defaults and a generic brief: `planned_request` (the epic
runner's request builder) with the planned kind (`code` when unset), model, review level, close, effort and merge, the
flag table's for any left out, slug
`i<id>-<topic words>` (`core::backlog::item_slug`; `item-<id>-` before 2026-12-19), no epic recorded, the stored brief or, when it is empty,
`core::backlog::item_brief` (its text, notes and the analysis file to read first), through `runner_brief`. The analysis
file is named as read-only context and never put on a `Writes:` line (a planned `Writes:` line is dropped); an `explore`
task, which needs a report path, writes `<analysis file stem>-report.md`. A start of an item never analyzed is refused
(`NotAnalyzed`); a `For you` item only moves, as before.

At a resume, an item whose lost task was its analyzer is never respawned: it stays blocked `task_lost` and the summary lists
it as "its analyzer was lost; re-analyze it" (`NotRespawned::Reanalyze`).

**Retry** (`ops::resume_backlog::retry`, `backlog retry`) is the user's respawn of
an analyzed plain top-level item blocked `task_lost` or `partial`, or of an item `in_progress` with no live task (stranded): the resume's own respawn (brief from the stored plan,
"Before the restart" handoff, undo of a half-spawned task, `count_respawn`), without the resume's respawn cap or its rule
for a dropped task (the user's retry overrides a drop), counted all the same. Who may be retried is the pure guard
`core::backlog::retry_refusal`: it refuses an item neither blocked by a lost or partial task nor stranded, a blocked epic's child (its runner
respawns it), an epic, an item whose lost task was its analyzer (re-analyze it) and an item never analyzed whose lost task's brief file is gone. A stranded item may be an epic's child: its runner never picks an item in progress up again, so the retry respawns it. A stranded item is refused while a live task holds its runner name, or for ten minutes after a runner claimed it, so it never gets a second task. An item never analyzed (a task spawned straight from a brief with `spawn --backlog`) is retried from that brief: with no stored plan, `item_plan` reads the lost task's `brief_path`. Start is `ops::backlog::start_or_approve`: the unblock above for an analysis under review, else
`backlog start`. A retry also revives an in-progress item whose linked task is `interrupted` by `process-lost` with its session `gone`
(`core::backlog::retry_route`, `Revival`): the task is resumed in a fresh session at once through `resume::resume_interrupted`, and an
`auto-resume` event is logged, so the tick's 12 h cap counts it. It is refused with the reason while dispatch is paused (or the machine is not
in normal mode) or the project has no room; the refusal of `backlog start` ("task X already works on it") then also names that the task is
interrupted, why it waits and when the tick resumes it (`resume_backlog::interrupted_note`). Retry is `headwork backlog retry <id>` and the console's `backlog_retry`; they call the same op and refuse as it
does. A retry or a `backlog start` of a stranded item whose brief the user-only check refuses blocks it `task_lost` with the refusal. An op's refusals are a typed `ops::refusal::Refusal`, which the console reports as a refusal; an error of any other type is a failure.

### Item to epic

`Store::make_epic(id, actor_task, by)` makes an item an epic once and never back, in one transaction: the pure guard
`core::backlog::check_make_epic` allows it only for a plain item (`ItemKind::Item`) with no parent, `in_progress`, whose
acting task is its analyzer, and refuses with a named reason otherwise (`AlreadyEpic`, `Child`, `NotUnderAnalysis`,
`NotItsAnalyzer`); it logs `backlog-kind` (`item`, `from: "item"`, `to: "epic"`, `task`). The analyzer's `analysis_split`
calls it.

### The orchestrator and its skills (removed)

The orchestrator session and its skills `headwork:grooming` and `headwork:planning` were removed on 2026-12-08
(`docs/decisions/2026-12-08-remove-orchestrator.md`). What they did runs in code or in the console: the user adds,
analyzes, starts and orders items there or with `headwork backlog`, and the analysis runner (section 17a) analyzes new
ideas by itself. The analyzer tells the user itself at its grill (section 15, "The grill"); see
`docs/decisions/2026-12-03-analyzer-grill.md`.

### CLI and tools

```bash
headwork backlog analyze <id>... [--note N] [--json]   # spawn an analyzer for each item
headwork backlog later <id> [--json]                    # Review back to the backlog
headwork backlog unblock <id>                           # from Review: start the item
headwork backlog start <id>                             # an analyzed item in the backlog: start it
headwork backlog start --now <id>                       # an item never analyzed: spawn its task at once (Start now)
```

#### Start now

`backlog start --now` (the console's `backlog_start` with `now`) is the user's go on an item that was
never analyzed. It takes a plain top-level item of an agent in the backlog and refuses an epic, an epic's child, the user's
own item and one already analyzed (a plain `start` takes that one from its plan, unchanged). The task kind is the plan's, else
`code`, and must be listed in `[dispatch] start_now_kinds` (default `["code", "explore"]`); any other kind is a typed
`Refusal` (a refusal), so an operational or review task is never spawned without an analysis. The flags are the
user's own, stored on the ticket when it was added or edited (`model`, `review`, `close`, `merge`), and the flag table's
(`core::flags::defaults`) for each left out. The brief is the stored one, else `item_brief` with no analysis. The move into
progress is `MoveVia::StartNow` with the reason `start now: the user's go, no analysis`, and a planned review is recorded in
the task's flag decision as decided by `user`. The analyzed path is not changed.

## 16. Epics merge part by part

Every epic is plain: its parts merge into the default branch one by one, in dependency order, and a part starts when every
dependency is done (sections 11 and 13). There is no epic branch, no integration child and no early start on a dependency's
branch; the feature was removed on 2026-12-10 (`docs/decisions/2026-12-10-drop-epic-integration-branches.md`, which supersedes
`2026-11-29-epic-integration-branch.md`, `2026-11-30-integration-child-from-the-start.md` and `2026-12-10-epics-merge-to-master.md`).
Migration 0061 dropped `epic_branches`, `task_bases` and `backlog_items.integration`.

What follows for an epic's plan:

- Each part is safe on the default branch when it merges alone: the default branch builds and passes its gate after every part,
  and the running headwork keeps working.
- The part that makes a change visible to the user (the switch, the flag, the command) is wired last, after the parts it depends
  on, so a half-done epic changes nothing a user can see.
- Two parts that both plan a store migration never run together: the per-project one-migration start hold (section 22) keeps the
  second waiting until the first is done.
- Nothing guards a release against a half-done epic; releases stay by hand.

The explorer and the analyzer split an epic along these lines (`rules/explorer.md`).

## 17. The go and the item runner

Decision: `docs/decisions/2026-12-08-stored-go-item-runner.md` (it replaces `docs/decisions/2026-11-29-night-list.md`).
Migration 0052 adds `backlog_items.go_at`, carries every item the old night flag marked over as a go, then drops
`night_ok` and the `night_switch` table.

An item with a go (`go_at`, the time the user said go) is one the user approved to start without anyone. There is no
night, window or switch: the go is one stored fact. Only the user sets it: `backlog edit <id> --go on|off` in their own
terminal. It is refused from workers and over MCP (`backlog_edit` has no
go field). The one other way is a typed planned add from the console tier: `backlog_add` with `start` `go` (the default of
`[dispatch] planned_start`) sets `go_at` with the plan in one transaction, only on a turn the user typed. Setting it on an item never analyzed is refused, naming `backlog analyze`: such an item can never start, and
its analysis would clear the go anyway. `backlog list --go` (the `go` filter of `backlog_list`) shows only items with a
go, a list line carries the fact `go`, and the JSON carries `go_at`. It is never exported to `backlog.md`.

### What starts

A pick needs an item in `backlog` or in an analysis block; a paused or `dep_paused` item is never picked (section 10, Paused).

While the machine is in `normal` mode, `spawn::pump` (queue, then the item runner `ops::items::run`, then the epic runner;
so the tick, `headwork queue`, a close's finish and resume all run it) starts ready items with the go, at any hour, in the
backlog's order (`position`, then id; the user sets it with the console's `backlog_order`). Ready:
top-level, owner agent, analyzed, past `not_before`, in a project headwork runs, and in `backlog` or in Review (blocked
`decision` by its analysis: the go approves the analysis). An item that is not ready is left alone and never claimed.
An item of a project this machine's config does not run is skipped silently every pass on purpose: the backlog is shared
by machines that run different projects, so it is no fault of the item. A plain item's stored plan is not checked before
the claim: a plan that does not make a task request (an unknown model, say) fails its start after the claim, so the item
is blocked `task_lost` with the parse error instead of being skipped silently forever.

The runner always acts as headwork (`Actor::Tick`), whoever ran the pump, so a pump a worker's close runs starts items
the same way. Each start is a claim, then the start:

- The claim (`Store::claim_item`) is one immediate transaction: it reads the item again and moves it to
  `in_progress` with no task, as headwork, from `backlog`, or out of Review by an unblock, only if it still has the go,
  is still ready, and the In progress column has room: for a plain item the column's limit (`headwork limit`,
  `docs/decisions/2026-12-10-column-wip-limits.md`, counting as `2026-12-13-wip-counts-active-work.md` says) is checked inside the same transaction against `column_limits`. A second pump at the same time finds the item `in_progress` and skips it, so one item never gets two
  tasks. The claim's `backlog-moved` event carries the reason `item claim` (`ITEM_CLAIM_REASON`), which tells it from
  headwork's other moves into `in_progress`.
- The start is `start_item` (the pump-free part of `backlog start`, also used by `backlog unblock`): a plain item spawns its
  task from its stored plan, linked to it. A claimed epic needs nothing more: its runner starts its children in the same
  pass.
- A task that started but whose link to the item was refused counts as started: `item-started` names it with
  `unlinked: true`, its queue lines go out as for any start, and the runner links the item to it again right away. When
  that link is refused too, the item stays `in_progress` with no task and the stale-claim reconcile links it later; it is
  never blocked `task_lost` while its task runs, so a Retry cannot spawn a duplicate.

The starts of one pass are also bounded by the constant `many_sessions` (20) minus the live sessions, as in the epic runner's pass; worker caps, gates and start holds apply as to any spawn. The pass reads the board's column counts (`ops::kanban::wip`) and pulls no plain item while the In progress column holds at least
its limit of active cards or at least the Needs you limit of cards wait on the user (the Needs you column plus the In progress tasks that only wait: a dialog ask, or the idle mark in working, review or merged; `docs/decisions/2026-12-13-wip-counts-active-work.md`), instead of trying a claim for every remaining candidate; it reads them again
after each claim and logs one `wip-full` for each stretch it skips a candidate for a full column. A running item counts in In progress while its task is active, not only the items with the go; waiting cards stay in the column and print as `In progress 3/5 · 2 waiting`. A store error on one candidate before
its claim is logged as `item-runner-error` and the pass goes on with the next.

### Failures and stale claims

A start that fails after its claim blocks the item `task_lost` with the error as its note (one line of at most 300
characters, `block_note_from_error`), so it shows in the "Needs you" digest and `backlog retry` respawns it. The go
stays. A store write that fails inside the pass (the block, an event) is logged as `item-runner-error` together with the
start's error, never in its place.

At the start of every pass the runner settles stale claims: a top-level plain item `in_progress` with no task whose
newest move into `in_progress` was a runner claim (by its reason, `item claim` or the old `night claim`, whatever the go
says now, so a claim whose go the user cleared within the grace is still settled) more than 10 minutes ago is linked to
the live task named for it (its item slug, or that slug with `-<number>`), else blocked `task_lost` with the note
`claimed but never linked`. A closed, dropped or failed task with that slug is not linked.

### The go's lifetime

The store clears `go_at` in the same transaction as the move whenever an item is finished (`done`), cancelled, moved back
to `backlog` (reopen, later) or analyzed again (an `analyze` move: a new analysis needs a new go). It stays through
`in_progress` and blocks, so a running item still counts in the In progress column and a failed start keeps its approval for
the Retry. A move that clears a set go says so with `go_cleared: true` in its `backlog-moved` event.

### Events

- `item-started` (`item`, `task`: the spawned task, null for an epic) per start; a task whose spawn could not link it adds
  `unlinked: true`, `linked` (whether the link made again right away took) and `why`;
- `item-start-failed` (`item`, `error`) when a claimed item could not start and was blocked `task_lost`;
- `item-runner-error` (`error`) when the pass, or a store write inside it, fails, the same error once until the next error-free pass;
- `item-runner-ok` after a full pass (the machine `normal`, every candidate tried) with no error that follows an
  `item-runner-error`; a pass that stops early because the machine is not `normal` proves nothing and logs none.
  The tick stage `items`, right after `epics` and with its own `tick-error` key, keeps the standing finding
  `item-runner-error` (notice `the item runner fails: <error>`) while the newest of the two is an `item-runner-error`.

Review asks are no longer batched for a morning push (since 2026-12-08): they are raised and reminded like any ask
(section 8).

## 17a. The analysis runner

Decision: `docs/decisions/2026-12-08-analysis-runner.md` (backlog #513, from the #509 exploration, finding 3). No migration.

An idea the user or an agent adds is analyzed by default: the analysis runner (`ops::analysis_runner::run`, last in
`spawn::pump`, after the item runner and the epic runner, so approved work takes the free sessions first) starts an
analyzer for it as `backlog analyze` does, at any hour, and its finished analysis starts the item by default (the user parks it with `backlog later` or
`backlog analyze --park`, drops it with `backlog cancel`); the downstream guards still hold (Allow asks for user-only
commands, review and merge levels, WIP limits, the dispatch pause, start holds, the epic churn cap).

An idea (`Store::analysis_candidates`, in the backlog's order: `position`, then id) is an item that is

- top-level and owned by an agent (a `For you` item and an epic's child are never analyzed);
- in `backlog`, so not paused (Pause is the user's opt-out), blocked, or waiting on a dependency;
- past its `not_before`, with every dependency done, in a project headwork runs (another project's item is skipped
  silently, as in the item runner);
- never worked on: no `backlog-moved` event ever linked a task to it (an analyzer, a Start now, a spawn), and no analysis
  of it was ever logged (a move of kind `analysis`).

The last rule is what keeps an idea from being analyzed in a loop: a grill Park moves the item back to `backlog`, but its
analysis is logged, so the runner never takes it again. The same holds for an analyzer that ended without a pick, a
Start now and any task that ran. Only the user's own `backlog analyze` brings such an item back. A planned add (section 15) is
the same case: its `DeskPlan` move is a logged analysis, so the runner skips the item and the item runner starts it.

Caps, all of which apply at once:

- `[dispatch] max_analyzers` (default 1; 0 turns the runner off): the analyzers that hold a slot
  (`Store::analyzers_holding`): every live analyzer, whoever started it (the user's `backlog analyze` included), plus
  fresh claims no analyzer took yet;
- the constant `many_sessions` (20) minus the live sessions bounds the starts of one pass;
- the machine in `normal` mode only (not while parking or parked);
- worker caps, gates and start holds, as for any spawn.

Each start is a claim first (`Store::claim_analysis`): one immediate transaction reads the item again, checks it is
still an idea, that no fresh claim holds it, and that fewer than `max_analyzers` hold a slot, then logs
`analysis-claimed` (`item`). The claim holds its slot until the analyzer's `analyze` move links it, or for 10 minutes
(`ANALYSIS_CLAIM_HOLD_S`) when none does, so two pumps at once never start more than the cap. A start that fails after
its claim logs `analysis-start-failed` (`item`, `error`): that frees the slot at once, the idea waits an hour
(`ANALYSIS_RETRY_AFTER_S`) before it is tried again, and the pass goes on with the next idea, so one idea that cannot
start never holds up the others. The guard lets headwork make the `analyze` move only from `backlog` and only for an
item never analyzed (section 15, Guard rows), so the once-only rule holds in core as well as in the store's query. The runner always acts as headwork (`Actor::Tick`), whoever ran the pump.

Events:

- `analysis-claimed` (`item`) per claim;
- `analysis-started` (`item`, `task`: the analyzer) per start;
- `analysis-start-failed` (`item`, `error`) per start that failed after its claim;
- `analysis-runner-error` (`error`) when a pass or a start fails; the same error once until the next error-free pass;
- `analysis-runner-ok` after a full pass with no error that follows an `analysis-runner-error`. A full pass tried every
  idea (no cap or room stopped it early), and no idea waits out a failed start.

The board's Analyze column, which shows the runner's queue and the analyzers at work, is backlog #514.

## 18. Refinement edits: project, parent, related items

Three edits a backlog refinement needs (backlog #318, epic #315), none of which needs a store migration.

- **Parent.** `backlog edit <id> --parent <epic>` and `--no-parent` (section 16).
- **Title.** Every item has a `title` of at most 70 characters; `text` stays the description. `backlog add --title`, `backlog edit
  --title` and the `title` argument of `backlog_add`, `backlog_edit` and `plan_add` set it. An item added without one gets the
  first clause of its text (up to an em dash, an en dash, `. `, `; ` or ` (`), cut to 70 characters with an ellipsis; migration
  0045 backfilled the existing items the same way. The title is not written to `backlog.md`.
- **Project.** `backlog edit <id> --project P` (`backlog_edit` with `project`) moves an item to another project. It is refused
  for an item whose live task runs in the old project. An epic's children may be in other projects, so moving a child or an epic does not touch the rest.
- **Related items.** `backlog relate <id> --see-also <other>` writes
  `See also #<other>` on `<id>` and `See also #<id>` on `<other>`; `--duplicate-of <other>` writes
  `Duplicate of #<other>` on `<id>` and `Duplicated by #<id>` on `<other>`. The links are note lines, so they show in the
  export and the item's notes and need no table; a line an item already holds is not added twice, and each changed item logs
  `backlog-edited`. A duplicate is not cancelled or merged by the link: cancel it with `backlog cancel`. The user only;
  a worker is refused.

## 19. Tickets

A backlog item is a ticket: the table `item_tasks` links it to every task that worked on it, so its page can show the whole
history after `backlog_items.task_id`, which stays the one live link, has moved on. A row is `(item_id, task_id, role,
linked_at)`; the role is `analyzer`, `worker`, `reviewer`, `respawn` or `replan`. Every move that links a task writes its row
in the same transaction (an analyze links an `analyzer`, a spawn a `worker`, a respawn a `respawn`, an epic's re-plan child a
`replan`), a task is linked once and keeps its first role, and migration 0040 backfilled the rows from the `backlog-moved`
and `backlog-respawned` events, the live links and the re-plans. The reviewer parts of an item's reviews are not stored in
`item_tasks`: the page derives them from `reviews.part_id`.

The page is read only and has four doors onto one value, `Store::item_view` (`ItemView`): the item's fields, its dependencies,
dependants and children, every linked task, and their pull requests, reviews with finding counts by resolution and their `decided` findings (`reviews[].decided`: finding, resolution, summary, note, citation and `reopen`, `{to}` or `{refused}` from `review_reopen::check`, filled in by `review_reopen::annotate` on all three doors below), asks,
newest recap per task and last reports.

- `headwork backlog show <id> [--json]`: plain text that is the ticket page (the text the old dashboard panel showed), or the `ItemView` JSON; an
  unknown id is an error. The first line is `#id title` (the text when there is no title). Fields always prints; Description
  (only when the text says more than the title), Dependencies, Children, Tasks, Pull requests, Activity, Reports, Replaced
  outputs and Children's outputs print only when they have lines, so an empty section leaves no heading and no `none`.
  Activity merges asks (placed at the answer time), reviews (at the finish time), recaps and reports into one list, newest
  first; a recap and the first unused report of the same task within 600 seconds are one entry, as the page merges them (recap bodies are cut to 10 lines). Reports are the current outputs without the `decision` and
  `review_summary` kinds, each with its path or URL.
- The MCP tool `item_show {id, include?}`: read only, any item of any project, for every role. It is compact: the item's
  fields (with `merge`, `close`, `effort`, `migration`, `scene`, `position` and `updated_at`), dependencies, frontier,
  dependents, children, tasks, pull requests, the newest report and the current outputs as facts. `include` adds
  `recaps`, `asks`, `reviews`, `comments`, `reports` (all of them), `excerpts`, `history` (replaced outputs) or `all`; a
  section left out is counted under `omitted`. `headwork backlog show` and the dashboard are unchanged.

### Outputs stored on a ticket

What agents produce for an item is stored on it in `item_outputs` (added to migration 0040, the epic's one migration):
`(id, item_id, task_id, kind, title, body, url, path, meta, created_by, created_at, superseded_by)`. The kind is one word of
`core::backlog::OutputKind`: `report`, `plan`, `decision`, `preview`, `render`, `note`, `pr_summary`, `review_summary` or
`link`; a new kind is a new word in code, never a migration. `meta` is a JSON object of free facts. Rows are immutable: a new
output of the same item and kind with the same `path` (or, without a path, the same title) replaces the current one, which
gets `superseded_by` and stays in the history; the writer's own output comes first, and a review task replaces none but its
own. Each store logs `item-output-added`.

The store row is authoritative and a file is its export, as `backlog.md` is the export of the backlog. `output_exports`
keeps, per path, the hash headwork last wrote. Writing a body to its file does nothing when the file already holds it,
writes it when the file is missing or holds what headwork wrote last, and copies a file changed by hand to
`<home>/output-backups/<millis>-<output id>-<file name>` before it overwrites it (`core::backlog::report_export`). headwork
only exports to paths under `[hooks] brief_writable`; a path elsewhere is kept as a pointer.

Who stores what:

- `analysis_finish` stores the analyzer's whole plan file, after it wrote the fixed headings, as a `plan` output titled
  `Analysis plan` with the file's path; a re-analysis replaces it.
- An exploration (a top-level task of kind `explore`) linked to an item stores its report at `done`: the text of the first
  `Writes:` path of its brief becomes a `report` output titled `Exploration report`, and that body is exported back to the
  file. A missing or empty file, an unchanged report or a task with several items stores nothing; an analyzer's file is its
  plan and is not stored twice. A failure never refuses `done`: it is logged as `report-store-failed` and `done`'s reply
  carries it as a warning.
- A task of any other kind (not a part, not an analyzer) stores every `.md` or `.txt` file its brief lists on `Writes:` lines
  under `[hooks] brief_writable` at `done`, on the item its brief names in its first line as `Backlog #<id>`, else on its single
  item: a `plan` when the file name contains `plan`, else a `report` titled after the file. This is how a plan
  or audit file reaches its ticket.
- `headwork backlog output backfill [--apply] [--json]` links, once, the notes files that item texts and notes name, and the
  `Writes:` files of the briefs of explorations linked to an item. It lists what it would store; `--apply` stores it. A file the
  item already holds as an output is left alone, so it can run again.
- `item_output_add {kind, title, body | path, url, meta}` stores any output. A worker stores on the item its own task works on
  (the single item linked to it now, else the single one `item_tasks` linked it to; with several it names one of them
  as `id`). A reviewer part's default is the item of the task it reviews. A task linked to or exploring an epic may name
  that epic or any of its children in `id`. Any other item is refused, naming the allowed ids. The console and desk have
  the tool too, with `id` required; the user names any `id` in the CLI. An export that fails after the row
  is stored comes back as `export_error`. A path alone (no `body`) on a text kind is read when the file lies under a
  `[hooks] brief_writable` root or in `<home>/epics`, `<home>/ideas` or `<home>/reports`; only the roots are ever exported. A text
  kind given only a `path` under `[hooks] brief_writable` stores that file's text (at most 512 KiB; elsewhere it is refused) and counts the file as written; `link`
  only points at its path or URL. A body given with a path under `[hooks] brief_writable` is exported there.
- A `preview` or `render` points at a file by path (see "Previews and renders" below).

#### Previews and renders

Thumbnails, clips, rendered videos and screenshots an agent produces for a ticket are stored as `preview` and `render`
outputs that reference the file by path; nothing is copied into a folder headwork owns (the user's decision, recorded in
`docs/decisions/2026-12-01-preview-outputs-by-path.md`).

- `item_output_add {kind: preview|render, path}` (and `headwork backlog output add`) checks that the path is an existing file
  and records, byte for byte, `size`, `sha256` and `media_type` (from the extension; absent for an extension the recorder
  does not serve) in `meta`, next to any `meta` the caller gave. A missing path is refused. Re-adding the same path replaces
  the current row as for any output.
- A `Merge` ask opened by a task that works on exactly one item attaches the file the session last sent with
  `SendUserFile` (within `file_window_secs`) as a `preview` output titled `Review preview`, made by the hook, and the
  stored question ends with `(preview: output #<id> on item #<item>)`. An item that already holds a current preview with the
  same `sha256` gets no second row, so asking again about an unchanged file adds nothing. A task with no or several items, a
  file that is gone and a failure (logged as a `review-preview` note on the task) attach nothing and never block the ask.
- The file can move or vanish (worktree cleaned): readers never fail on it. `item_show`, `item_output_list`,
  `backlog show --json` and `GET /api/items/<id>` set `missing: true` on a preview or render whose file is gone (`false` while
  it is there; absent for other kinds), and the text forms print `[missing]`. The stored row, its hash and its history stay.

Reading them: `item_output_list {id}` and `headwork backlog output list <id> [--json]` return the current outputs, the
replaced ones (both newest first) and, for an epic, its children's current outputs. `ItemView` carries the same value as
`outputs`, so `item_show`, `backlog show` (sections Reports, Replaced outputs and Children's outputs, each only when not empty; `backlog output list` prints `no outputs` when there are none) and
`GET /api/items/<id>` include them. `GET /api/items/<id>/analysis` serves the current `plan` output stored by the item's
analyzer with `source: "store"`, and reads that analyzer's plan file only when it stored none (`source: "file"`). Paths are
stored trimmed, with `~` expanded and forward slashes.

The agent-facing MCP reads disclose progressively: `item_show` shows each current output as its facts plus `body_chars` (the
body's size in characters), with `include: ["excerpts"]` an `excerpt` (its first 400 characters, cut at a character
boundary), with `history` each replaced output as facts and `body_chars`, and an epic's children's outputs as id, kind, title and item id. `item_output_show {id}` returns one
output in full by its output id, for every worker, as `item_show` is read. `item_output_add` answers with the
stored output's facts, `body_chars`, the `replaced` id and the export result, never the body. `item_output_list` keeps full bodies.
`headwork backlog output add <id> --kind K --title T [--body B | --body-file F] [--path P] [--url U] [--meta JSON]` stores
one from the CLI.

### Decisions, review outcomes and recaps on a ticket

Migration 0042 adds `reviews.summary` (the final text) and `reviews.outcome` (`core::ReviewOutcome`: `approved`, `fixed`,
`dropped` or `failed`) and backfills both, and backfills the decisions below from answered asks.

- **Decisions.** `Store::answer_ask` (so the dialog hook, `headwork answer` and the pane all) inserts a `decision` output on
  the item the asking task works on (the single item linked now, else the single one `item_tasks` linked it to; none or
  several stores nothing). Title: the question on one line; body: question, options and `Answer: <choice>`; `meta`: `ask`,
  `kind`, `topic`, `options`, `answer`, `channel` (`dialog` for an ask asked in a session's own dialog, else the answering
  actor: `user`, `hook`) and `answered_at`. Only `question` and `review` asks count; permission and tool asks
  and answers that headwork settled itself (`headwork: ...`) leave none. One row per ask, and decisions never replace one
  another by title. Long-form decisions stay in `docs/decisions/*.md`; a session that records one stores a `decision` output
  with `item_output_add {kind: "decision", path: "docs/decisions/<file>.md"}`, so the ticket only indexes it.
- **Reviews.** `Store::move_review` fills `summary` and `outcome` when a review ends (done, cancelled or failed, so
  `review_finish`, a cancel by the close or the user and a failed reviewer all count) and stores a `review_summary` output
  titled `Review <id>: <outcome>` on the reviewed task's item. The outcome is `failed` or `dropped` for those end states;
  for a finished review `fixed` when a finding was fixed (a finding the user kept is fixed by the lead before the review can finish), else `approved`.
  `headwork backlog show` prints `outcome=` on the review line in Activity.
- **Recaps.** `item_show` and `backlog show` list the newest recap of each linked task (a view of `recaps`, no copy).

### Agents read and write the ticket

Phase P6 of the epic makes the ticket the place agents collaborate; a file under `notes/` is an export.

- **Read.** A task session linked to an item gets one line at SessionStart naming the item (and its epic) and telling it to
  call `item_show` (`hook::item_line`; no dump; `include` adds the history). The worker, explorer, lead and reviewer rules say to start
  with `item_show` and read earlier reports, plans, decisions and review outcomes there. The analyzer and re-plan briefs
  name the item id and `item_show` instead of a notes path to read.
- **Write.** Agents attach reports, plans, previews and notes with `item_output_add`. An explorer's `report` output with a
  `body` and no `path` gets one in `outputs::explorer_report_path`: the brief's `Writes:` file when it has one, unless the task is an analyzer
  (its `Writes:` file is its plan) or the item holds a non-report output at that path (never overwritten), else
  `<first [hooks] brief_writable root>/reports/<item id>-<slug of the title>.md` (`<home>/reports/...` when no root is configured, written but never committed: the
  report stays on the ticket only). A report with another title is a file of its own; the same title is a new version.
  The open-questions ask rule reads the task's stored reports when it has no file. The re-plan explorer
  stores its plan notes file as a `plan` output on the epic (`item_output_add` with kind `plan` and the path), exported as before.
- **Guard.** `explore-no-report` no longer applies to an exploration spawned `--backlog <id>` or by the epic runner (the
  ticket holds the report); an exploration with no explicit item still needs a `Writes:` path. `done` still stores a
  `Writes:` report file as before.
### Allowed commands

`backlog_items.allow_ask` (migration 0051; a JSON array of strings, NULL when empty) holds the exact user-only commands the
user allows the item's task to ask for (`docs/decisions/2026-12-07-start-holds.md`). Only the user sets it: `backlog edit
<id> --allow-ask "<cmd>"` (repeatable, replacing the earlier ones) and `--no-allow-ask` with no managed `HEADWORK_SESSION`,
and the `allow_ask` list of an item edit. `Store::set_item_allow_ask` refuses any actor but the user with
"allowed commands are set only by the user" and logs `item-allow-ask` (`item`, `commands`); no MCP tool takes the field, and
`backlog_add`, `backlog_edit`, `plan_add`, `plan_edit` and the `analysis_*` tools refuse a call that names `allow_ask` with
that message. Each command is checked when set with the spawn's own rule (`user_go::check_allow_ask`): one line, no
backtick, not blank, and it runs a configured user-only command. The commands show on the ticket (`allow_ask` in the
`ItemView` JSON, `allowed command:` lines in `backlog show`). A start of the item (`start_now`, `spawn_planned`, the epic
runner's child spawn, a respawn; never an analysis) passes them as the spawn's `--allow-ask`, so the task's first action is the `Allow`
ask; so does `spawn --backlog N` and the MCP `spawn` with `backlog`. They are added after the request's own commands,
without repeats, and only when the spawn's kind is main-only in the project (`headwork release`: also on any kind of the
`[update]` project but `explore` and `review`; `may_ask_for` in `ops/backlog.rs`, for setting them too); otherwise they are left out, the event
`item-allow-ask-skipped` is logged and the CLI or MCP result says so. An analyzer start takes none. Setting is refused
when the item's planned kind (default `code`) is not main-only in its project, and a later edit that changes the kind or
the project to one that is not main-only is refused while commands are stored, unless the edit clears them. The commands
are checked before anything is written; the edit and the commands are written in two steps, not all-or-nothing. The flag
table sees `allow_asks`, so the merge stays `ask`.

### Unread results

A done item whose result the user has not looked at is unread (migration 0050, `backlog_items.results_read_at`). A result is a
current `report`, `plan` or `decision` output stored by an `explore` task; code tasks' reports never
count. The item is unread while such an output is newer than its mark (never marked: any). Migration 0050 marks the items done
more than three days earlier read. A cancelled item never counts, and an epic stands for its own results plus its children's.
`headwork_core::backlog::unread_items` is the pure rule.

- `headwork read <id>` marks an item (an epic's children with it) read, `headwork read --all` every unread result,
  `headwork unread <id>` clears the mark. Workers refuse both; each logs `item-read` or `item-unread`. The console's
  `backlog_read` takes `id` (with `unread` to clear) or `all: true` for every unread result, exactly one of the two.
- Answering counts as reading: when the user's answer to an ask (the dialog pick the hook records, `headwork answer`, or the
  the console's `answer` tool) stores a `decision` output on the item its task works on, `Store::answer_ask`
  marks that item read in the same transaction (never its epic or children) and logs `item-read` with
  `{item, by: "ask", ask}`. The mark is the later of the answer time and the decision's `created_at`, so the user's own answer
  never leaves the item unread; a report stored afterwards does. The tick's settled answers (`headwork: ...`, actor `tick`)
  and permission or tool asks mark nothing. There is no setting: `headwork unread <id>` undoes it.
- `backlog show` and `item_show` carry `results_read_at` and `unread`; `backlog list --unread` lists the unread items whatever
  their status; the digest has a line `unread #<id> <title>: <kind> <age>` inside its ten-line cap; `headwork board` ends with
  `unread results: N`; `/api/kanban` has an `unread` list (item, kind, created_at, title, project).
- The mark is set by `backlog read <id>` (or `read --all`, the console's `backlog_read`) and cleared by `backlog unread <id>`. Showing an item never changes the mark.

## 20. Refinement: `backlog refine`

Backlog #319, epic #315 (`S:/Code/notes/ideas/315-backlog-refinement-task.md`). On 2026-11-30, 24 of the 50 open items needed
cleanup, and most of it could be found by reading the items. `headwork backlog refine [--json] [--apply]` lists them by kind.
The detector is pure (`core::backlog::refine`); `ops::refine` gathers the open items, the done items, the newest 30 merged pull
requests (title, body, commit messages, read through the git host; one the host cannot answer is skipped) and the project names.

| Kind | Found when | Proposed change | Safe |
|---|---|---|---|
| `delivered-unlinked` | a merged pull request names the item as `backlog #N`, or a done item's text, notes or done note says `ends`, `supersedes`, `replaces`, `delivers`, `closes` or `resolves #N`; no live task holds it | done, with the evidence as note | no |
| `superseded-by-text` | its text says `until #N`, `superseded by #N`, `replaced by #N`, `obsolete once #N`, or (with `interim`) names `#N`, and #N is done | cancel, superseded by #N | no |
| `date-in-text` | a `YYYY-MM-DD` in the text (standing alone: not inside a file name, and not after `before`, `by`, `until`, `due` or `deadline`), status `backlog`, no `not_before` and no `due` | set `not_before` to the first date later than `added` (a date on or before it is a record, not a wait) | yes |
| `waits-in-text` | status `backlog`, owner `agent`, no live task, and the text says (whole words) `needs the user's`, `needs your`, `waits for|on the user`, `waiting for|on`, `waits for|on`, `when ... exists`, or `late|early|mid <month>` | block `decision` when it waits on the user's goal, budget, choice or approval, else `event`, with the clause as note | yes |
| `dep-done-with-condition` | status `backlog`, every dependency done, and the text adds `only if`, `only when` or `unless` | block `event` with the condition | no |
| `stale-age` | status `backlog`, `added` more than `stale_days` (14) ago, no task, notes, dates, parent or dependency | ask: date, cancel or keep | no |
| `shared-source-group` | three or more open items with no epic cite the same `Source:` note | group under one epic (one finding, on the lowest id) | no |
| `project-mismatch` | the text names exactly one other project and never its own, and its epic is not filed in its own project | move to that project | no |

Epics, done items, cancelled items and paused or `dep_paused` items never get a finding (they are left out of the shared-source groups too). Only the two kinds the item's own words decide are safe. `--apply`
makes only those, through the existing verbs (`backlog edit --not-before`, and a block by `MoveVia::Refine`, which the guard
lets headwork use only on an item in the backlog for `decision` or `event`), logs one `backlog-refined` event per change
(`item`, `kind`, `summary`, `evidence`), and a `backlog-refine-ran` event for the run. The digest lists the changes for 24 h
(section 8, line 8). Every change is undone with one verb (`backlog edit`, `backlog unblock`), and stays undone: an item is
refined at most once per kind (the `backlog-refined` event is the memory), so an `unblock` is not blocked again the next day.
`--apply` reads no pull request (only the proposals need them), and the manual `--apply` runs as headwork whoever types it, but
only the tick's daily run logs `backlog-refine-ran`; the plain `refine` reads the newest 30 merged pull requests and stops at the
first the host cannot answer, saying `partial`.

The tick runs the apply once a day, from the hour of `push_hour` on and before the digest push (stage `refine`;
`refine = true`, the default; `stale_days`, default 14). `--json` prints the proposals for a reader that checks them.

### Judgement

The unsafe kinds need judgement. A plain `backlog refine` (not `--apply`) logs `backlog-refine-reviewed`; that event is the
record of a refinement, whoever read it. The grooming skill's step 0 and the weekly refine explorer (both were the
orchestrator's) were removed on 2026-12-08: the judgement pass over the whole open backlog (duplicates, items that are one
piece of work, clusters that should become an epic, items that belong in an existing epic) is the groom ticket of section 21,
which the user starts, and its proposals are applied only on the user's approval.

When no refinement read was logged for `refine_days` days (default 7) and open items exist, the digest shows
`backlog refine due` (section 8, line 9); the user starts a groom ticket.

## 21. The groom ticket

Decision: `docs/decisions/2026-12-07-grooming-split.md`. Epic #223, child C7. Grooming needs no orchestrator (removed on 2026-12-08):
the mechanical half is code, the judgement half is a ticket.

### The groom ticket

`POST /api/groom` (`{project}`, behind the token like every write) adds an item "Groom the open backlog" in the project and
starts an `explore` task on it (`ops::groom::start`; review 0). The explorer is read only: it reads the open backlog and the
notes and stores each proposal as a `note` output on the ticket whose title starts `Proposal:` and whose `meta` is
`{"groom": {"action": ..., ...}}`:

| action | meta fields | applied through |
|---|---|---|
| `cancel` | `ids`, `reason` | `POST /api/items/cancel` |
| `depend` | `item`, `on` | `POST /api/items/<item>/depend` |
| `edit` | `item`, `fields` (for an epic: `{"parent": N}`) | `POST /api/items/<item>/edit` |
| `order` | `item`, `before` (none: last) | `POST /api/items/order` |

The ticket page shows an Apply button on each current proposal output; it asks to confirm, then posts the mapped write. The
explorer never edits an item itself, and a proposal the page cannot map has no button.

## 22. Start holds

Two plan facts keep tasks of one project from colliding: `migration` (the task adds a numbered store migration) and
`scene` (the me-sim scene id it works on). The analyzer and an epic's explorer plan them with `analysis_brief`,
`plan_add` and `plan_edit`; `backlog edit --migration on|off --scene ID` and the console's `backlog_edit` set them too. A scene has one rule in core (`check_scene`, `parse_scene`)
for every input path (CLI, console, MCP; the store only trims): trimmed, at most 100 characters, no control characters;
blank is none on adds and spawns and clears it on edits (`--scene ""`, `""` in `plan_edit` or the edit
route). `--migration off` (or `false`) clears the migration. Migration 0051 added both columns.
They are stored on the item (`backlog_items.migration`, `backlog_items.scene`) and copied to the task row
(`tasks.migration`, `tasks.scene`) at its spawn, before the queue pump, from the item's plan (start now, the start of an
analyzed item, an epic child, a respawn), from `spawn --migration --scene ID`, the MCP `spawn` (`migration`, `scene`) or
a lead's `part_spawn` (`migration`, `scene`). A spawn linked to an item (`spawn --backlog N`, the MCP `spawn` with `backlog`,
start now, an analyzed start, the epic runner, a respawn) takes the item's plan in one place: `migration` is OR-ed with the
explicit flag; an explicit `scene` wins over the planned one, else the planned one is used; an explorer task takes no planned
holds; an analyzer start takes no allowed commands. The item's allowed commands are added only for a main-only kind
(section "Allowed commands"). The user-go and merge checks see the merged request; the holds are written in the task's
INSERT (`NewTask.holds`).

- The rule is `core::backlog::start_hold`. A candidate is held by another live task (neither queued nor over) of the
  same project when both plan a migration, or when both name the same scene (compared trimmed). A lead and its parts
  never hold each other (a deliberate exception to the one-agent-per-scene rule: the lead hands its scene to its part and
  coordinates instead of editing it); two parts of one lead on one scene do.
- The guard is `Store::start_task`: it refuses as `Refusal::Held` (`start-held: held: task X holds ...`), so every start
  path is covered (the queue, the item and epic runners, a CLI spawn, the console). A held task stays `queued` and
  starts in the first pump after its holder closes. The `refused` event is logged once while the same hold repeats.
- The item and epic runners check an item's plan before they claim it. A held item takes no item or stage slot and the
  runner moves on; `item-held` (`item`, `holder`, `hold`) is logged once per item and holder.
- Subagents are not seen by headwork; the rules keep covering them in prose (`docs/decisions/2026-12-07-start-holds.md`).

## 23. The follow-up item of a PR comment

A counting comment on a pull request that is merged or closed, whose task is closed, has nobody to receive it. The tick files a backlog item for it (epic #501, `docs/internals.md`, "Comments with no live session"): in the closed task's project, owned by the agent, task kind `code`, with the text `Answer the user's comment on <url>: "<quote>"`, the title `Answer the comment on PR #N`, the stored brief that holds every comment in full, and the notes that name the pull request and the old item (`Follows #N`). It is started at once as an ordinary item spawn linked to the item, so it shows on the board like any other item. The task opens a new branch and pull request and answers each comment with `pr_reply`; the comments are routed to it. There is one item per pull request while it is open: later comments go to its task. The old task and its item are never reopened. The event is `pr-comment-followup`.
