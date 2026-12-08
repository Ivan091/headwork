# The backlog in the store

Status: built (the store, `headwork backlog`, the orchestrator's tools, import, on-demand export, the spawn link, the "Needs you"
digest of section 8, the stored statuses of section 10, and the idea flow's phases F1 and F2 of section 15: analyze,
the analyzer's `analysis_*` tools and the `analysis-unfinished` guard, review, later, start from the plan).

The user's backlog of deferred work used to be one Markdown file, `S:/Code/todo.md`, edited by hand by the
orchestrator. A session that read it had to re-parse prose; two sessions could overwrite each other; nothing tied an item
to the task that finished it. The list now lives in headwork's store; `headwork backlog export --file` writes a `backlog.md` on demand.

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
| `owner` | `user` or `agent`: the only place ownership lives. A leading `For you:` or `For you (...):` (any case) is removed from the text when an item is imported, added or edited, and sets `user` |
| `added`, `not_before`, `due` | `YYYY-MM-DD` or none |
| `done_on`, `done_note` | When an item was done or cancelled, and what was said |
| `task_id` | The task spawned for it |
| `position` | The backlog's order, followed by the export, the board, an epic's children and the item runner: an import keeps file order, a new item goes last, the dashboard's order route moves one before another (`backlog-ordered`) |

`backlog_files` holds one row per `backlog.md` path: `imported_at`, and the `export_hash` and `exported_at` of the last export.

Events: `backlog-added`, `backlog-moved` (every status move, section 10), `backlog-edited` (a change of the fields),
`backlog-imported`, `backlog-exported`, and `backlog-export-overwrote` when an export replaced a file edited by hand.
`backlog-done` and `backlog-dropped`, written before migration 0031, stay in the log as they are.

## 2. The file format

`parse` and `render` in `core/src/backlog.rs` are pure.

| In the file | Becomes |
|---|---|
| `# Backlog` and prose right under it | Ignored, not reported |
| `## <heading>` | The project; `### <heading>` the section, cleared by the next `##` |
| `## Done`, `## Cancelled`, `## Dropped` (also `## Done (last 20)`) | Every item below is done, or cancelled; project `general` |
| `- [ ] body` | In the backlog, or the status its tag names |
| `- [ ] body [in progress]`, `[in progress: task <name> <state>]` | In progress; the task part is ignored |
| `- [ ] body [blocked: <reason>]`, `[blocked: <reason>: <note>]` | Blocked; back to the backlog on unblock, or to in progress when the reason is followed by `, from in progress` (`[blocked: task_lost, from in progress: task x dropped]`) |
| A `[in progress: ...]` or `[blocked: ...]` tag that cannot be read | The item is imported in the backlog as plain text, the tag kept in its text, and the import lists a warning for the line. Only `[in progress]`, `[in progress: ...]` and `[blocked: ...]` count as tags: `Collect [in progress reports]` is plain text |
| `- [x] body` | Done, or cancelled when its trailing group starts with `cancelled`, `dropped` or `superseded` |
| `- body` | Cancelled under `## Cancelled` or `## Dropped`, done under `## Done`; anywhere else it is reported |
| An indented `  - note` right after an item | One of its notes |
| `(done D: note)`, `(cancelled D: note)`, `(dropped D: note)`, `(superseded ...)` last on a checked item | `done_on` (the first date in it, if any) and `done_note`; removed from the text. In an open item it stays in the text |
| `(added D)`, `(not before D)`, `(due D)`, `(by D)` | The date field; the group is removed from the text only when it is exactly that |
| `added D` inside a longer group, `due D` anywhere | The date field; the text is left as it is |
| Anything else non-blank | Reported as `Unparsed { line_no, line, reason }` |

Lines are split on `\n` only, so a stray `\r` inside a line stays and one at its end goes. A line that starts with
`#` and is not `#`, `##` or `###` is reported too.

The export (`render`) writes the title and one intro paragraph, then every open item by project (in the order of the
projects' first items, `general` last) with the items that have no section first and each section after, then
`## Done (last 20)` with the 20 most recent done items. An item prints `For you: ` when its owner is the user (and only then), and `(not before D) (due D) (added D)` unless the
text already says that date. An item in progress ends with `[in progress]`, or `[in progress: task <name> <task state>]`
when a task is linked; a blocked one with `[blocked: <reason>]` or `[blocked: <reason>: <note>]`, with `, from in progress`
after the reason when an unblock returns it there; an item in the backlog
has no tag. The reader also takes the earlier `(task <name>)` and `(task <name>, <state>)`. Cancelled items are not
written. The reader understands what the renderer writes: a test renders then parses and compares text, status, owner
and dates.

## 3. Import

`headwork backlog import [--file P] [--dry-run]` reads the file (`--file` is required), matches each item to the store by
text, and adds the ones the store lacks.

- Identity is the text with whitespace collapsed and a leading `For you:` or `For you (...):` removed. An item whose text a row already has,
  in any state, counts as `already` and is skipped. A second line with the same text in the same file counts as
  `duplicate` and is skipped.
- It never deletes or changes a row and never writes the file. Importing the same file twice adds nothing.
- It is the one way in that skips the status guard: it restores the statuses the file names (done, cancelled, in
  progress, blocked), where `add` and `backlog_add` pass `transition(None, backlog, ...)` and always add to the backlog.
- It prints the counts, every unparsed line with its number and reason, and every warning (an item taken with a status
  tag it could not read), and records `backlog_files.imported_at`.
  `--dry-run` prints the same and writes nothing, not even `imported_at`.

## 4. Export

`headwork backlog export --file P` writes the store to the file, on demand only: no change, close or tick exports (the
automatic export and the `[backlog] file` key were removed on 2026-12-07, `docs/decisions/2026-12-07-remove-backlog-export.md`).

1. Render. When the content hashes to `backlog_files.export_hash` and the file exists, nothing is written (a file edited by
   hand stays until the store changes). The hash ignores the difference between `\n` and `\r\n`, so a Windows checkout
   does not look edited. A file that is missing is written again.
2. A file that exists while `backlog_files` has neither `imported_at` nor an `export_hash` for its path is never written: the
   command says "run `headwork backlog import` first". A file headwork created itself has an `export_hash`, so it counts
   as imported.
3. The new content is written to a temp file in the same folder (its name is unique per call). Then, when the file on
   disk no longer hashes to `export_hash` (edited by hand since the last export, or never exported after an import), it
   is copied to `<home>/backlog-backups/backlog-<timestamp>.md` (the newest 10 are kept), `backlog-export-overwrote` is logged with
   the copy's path and the command's output names the copy. A temp file that cannot be written makes no copy and no event.
4. The temp file is renamed over the file.

The path is made absolute (and resolved when the file exists) before it is used as the key of `backlog_files`, so `--file
backlog.md` and its absolute path are one record.

headwork never commits the file. Without `--file`, nothing is exported and the output says so. A failed export is the
command's error.

## 5. Commands and tools

```bash
headwork backlog [list] [--project P] [--owner user|agent] [--status open|backlog|in_progress|blocked|done|cancelled|all] [--epic ID] [--go] [--json]
headwork backlog add <project> <text> [--title T] [--section S] [--owner user|agent] [--not-before D] [--due D] [--note N]...
headwork backlog analyze <id>... [--note N]   # spawn an analyzer per item (section 15)
headwork backlog later <id>          # an item in Review back to the backlog (section 15)
headwork backlog start <id>          # an analyzed item: spawn its task from the plan, or run an epic (section 15)
headwork backlog block <id> --reason decision|event|paused --note N   # paused: put off on purpose (section 10, Paused)
headwork backlog unblock <id>
headwork backlog cancel <id> [--reason R]
headwork backlog done <id> [--note N]
headwork backlog reopen <id>
headwork backlog retry <id>          # the dashboard's Retry: respawn an item blocked task_lost or partial (section 15)
headwork backlog relate <id> --see-also <id> | --duplicate-of <id>   # a note line on each item (section 18)
headwork backlog refine [--apply] [--json]   # open items that need cleanup, by kind; --apply makes the safe kinds (section 20)
headwork backlog edit <id> [--text T] [--title T] [--project P] [--section S|none] [--owner O] [--not-before D|none] [--due D|none] [--append T] [--go on|off] [--groomed on|off] [--parent EPIC | --no-parent] [--model M] [--review N] [--merge ask|auto] [--close C] [--effort E] [--allow-ask "<cmd>"]... [--no-allow-ask] [--migration on|off] [--scene ID]   # --allow-ask and --no-allow-ask are the user's alone (no managed session; the store refuses any other actor), each command one line without backticks that runs a configured user-only command, replacing the earlier ones; the item's task carries them as its first-action Allow ask; the --model to --effort plan fields: the flag table fills those never set
headwork backlog integrate <epic>   # ship the finished stages of an integration epic, the rest to a follow-up epic (section 16)
headwork backlog import [--file P] [--dry-run] [--json]
headwork backlog export [--file P] [--json]
```

A list line is `#<id> [<project>/<section>] <text> (owner, status, dates, task <name>, <state>)`; the status is left out
for an item in the backlog. `--status` defaults to `open` (backlog, in progress and blocked).

An item must be writable to the file: the text is non-empty and one line, the project is non-empty, one line, does not
start with `#` and does not start with Done, Cancelled or Dropped (those headings hold finished items), the section is one line
and does not start with `#`, and each note is one line (a leading `- ` is dropped). `add` and `edit` trim, read the text
as an import reads a line (date groups become the fields, a `For you:` prefix the owner; an explicit option wins) and
refuse what is left with the reason; the store refuses it too.

The orchestrator has `backlog_list` (with `status`), `backlog_add`, `backlog_analyze`, `backlog_later`, `backlog_start`, `backlog_block`, `backlog_unblock`,
`backlog_relate`, `backlog_cancel` (its `reason` is required), `backlog_done`, `backlog_reopen`, `backlog_retry` (the respawn of a lost item) and `backlog_edit` with the same filters and
fields; each returns the item lines. Workers have none of them, except an explorer (a task of kind `explore`, not a part):
it has `backlog_list` and a narrow `backlog_add` that adds only what the user picked in its `Backlog` ask (`backlog-unasked`
otherwise), logs `backlog-added` with its task and appends ` Source: <report>, task <name>` (`docs/decisions/2026-11-27-explore-kind.md`).
It may also create one epic for its picks (`epic`, once per pick, not counted against them, related `See also` to its own item) and
set it as the `parent` of its items (`docs/decisions/2026-12-08-explorer-creates-epic.md`).
A lead (not a part) also has `backlog_list` and `backlog_add`, whose add is a proposal: a plain item for an agent (no epic, parent, `after` or owner `user`), blocked `decision` with a note naming the lead and its item, the event `item-proposed`, at most 5 per task; the digest lists it as a blocked decision with that note until the user unblocks or starts it (`docs/decisions/2026-12-07-start-holds.md`).
An epic explorer (section 12) also has the `plan_*` tools: `plan_add` adds its epic's children with no pick cap, and
`plan_add` with `after`, `plan_depend` and `plan_undepend` order them. `backlog_analyze` on an epic spawns that explorer
(section 15).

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

The store is local to each machine. Two machines that both import the same `backlog.md` and then change items would
diverge; nothing exports the list for git to carry any more, so the store of one machine is the list.

## 8. "Needs you": what waits on the user

`headwork digest [--json]` lists what waits on the user, at most ten lines with the header (`core/src/digest.rs`, pure;
`ops/digest.rs` gathers the facts; the reads are in `store/src/digest.rs` and touch no network and no process). Empty
when nothing waits. In order:

Paused and `dep_paused` items never show here, whatever their owner or date (section 10, Paused).

1. `ask <id> <task>: <first words> (waiting 3h)`: asks pending or open, oldest first; an ask of the orchestrator says
   `orchestrator`.
2. `backlog #<id>: <text, 80 characters> (due D)` or `(from D)`: open items whose due date is today or past, or whose
   `not_before` is today or past, by date.
3. `migration note <source>/<id>: <title>`: the notes the tick last found pending (its standing `migration-pending`
   findings; nothing is fetched, so a machine whose tick never ran lists none).
4. `pr <task>: <urls>`: open pull requests waiting for the user (definition below).
5. `finding <kind> <task> (open 5h)`: standing tick findings older than `finding_hours` (default 3), except
   pending notes. Gate findings and `merged-idle` show at once.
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

- At the orchestrator's session start, after its rules. The rules fill most of the hook's 10,000 characters, so a digest
  that does not fit whole is cut (fewer lines, then a one-line count), logged as `digest-deferred`, and handed over
  complete with the session's first prompt (`digest-delivered`).
- On top of `board` and `status` (the commands, not `--json`, and the orchestrator's tools of the same names), above
  `headwork recap <name>`, in the orchestrator's mechanical recap a park stores, and at the top of the summary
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
| Tables `todos`, `todo_files`, index `todos_by_task` | `backlog_items`, `backlog_files` (with the new `configured_at`), `backlog_items_by_task` | nothing to keep: migration 0027 moves the rows and rewrites the event types `todo-*` to `backlog-*` |
| Config `[todo]` | `[backlog]` | a retired key (`RETIRED_KEYS`): the section is ignored with one warning, its keys move to `[backlog]` when that is not set. `headwork doctor` (check `config-keys`) names it |
| The folder `<home>/todo-backups` | `<home>/backlog-backups` | left in place: never listed, pruned, moved or deleted; new copies go to the new folder |
| Item state `open`, `done`, `dropped` (migration 0031) | status `backlog`, `in_progress`, `blocked`, `done`, `cancelled` | `/api/backlog` still reads `state` with `open` (backlog, in progress, blocked), `done`, `dropped` (cancelled) and `all`; the CLI `--state` and the `state` argument of `backlog_list` are gone |
| Event `backlog-moved` for a move of the generated file | `backlog-file-moved` | events written before keep the old name |

The spawn result carries `backlog_unlinked`; events are `backlog-*` with no alias. The earlier migration note `2026-11-26-todo-in-store` now uses the backlog names and points
to `2026-11-26-todo-to-backlog`.

## 10. Stored statuses

Each item's status is stored. Every move goes through one pure guard, `transition(from, to, actor, facts)` in
`crates/core/src/backlog/status.rs`, and adds through `transition(None, backlog, ...)`; import is the one way in that
skips the guard (section 3). A move is written by one store call, `Store::move_backlog_item`, which writes the row and the event
`backlog-moved` (`item`, `from`, `to`, `actor`, `reason`, `kind`, `task`) in one transaction. The design is
`S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`; this is its phases P1 and P2 (dependencies and epics are P3, section 11; no automatic respawn yet; a respawn by hand is `spawn --backlog` of a `task_lost` or `partial` item). Decisions: `docs/decisions/2026-11-27-stored-backlog-statuses.md`.

| Status | Meaning |
|---|---|
| `backlog` | Wanted, not started |
| `in_progress` | Spun up: a task works on it, or is about to |
| `blocked` | Cannot move until something happens; `blocked_reason` is `depends`, `task_lost`, `partial`, `decision`, `event`, `dep_cancelled`, `paused` or `dep_paused`, with a note and the status to return to; `paused` and `dep_paused` are the user's deliberate pause, see Paused below |
| `done` | Finished |
| `cancelled` | Not wanted any more; kept in the store, never exported (it replaces `dropped`) |

Actors: the user (the CLI with no `HEADWORK_SESSION`), the orchestrator (its tools, or the CLI in its session: the role is
the store's row of the session `HEADWORK_SESSION` names, never `HEADWORK_ROLE`; an unknown session acts as a worker),
an explorer (an epic explorer's `plan_*` tools, section 12: its epic's children, and its epic itself only for `plan_finish`;
an exploration adding its picks with `backlog_add` adds plain items), a worker (its own linked item only; an item's
analyzer also blocks its item for review with `analysis_finish`, section 15) and headwork (close, tick, hooks).

| From | To | Who |
|---|---|---|
| (new) | `backlog` | user, orchestrator, explorer (`plan_add` for its epic's children, `backlog_add` for picks), headwork |
| (new) | `blocked` (`depends`) | explorer, on its epic's children (a `plan_add` with an open dependency is added, then settled to `depends`) |
| `backlog` | `in_progress` | user (`backlog start`), orchestrator (`backlog_start`, `spawn --backlog`), headwork; refused for an item whose project headwork does not run; a bare start (`via plain`) by the user or the orchestrator of an item never analyzed is refused (`NotAnalyzed`), a spawn (`via spawn`) and headwork pass (section 15) |
| `backlog`, `blocked` (`decision`, `task_lost`, `partial`) | `in_progress` | user, orchestrator: `backlog analyze` (`via analyze`, move kind `analyze`, section 15); headwork, the analysis runner, only from `backlog` and only for an item never analyzed (section 17a) |
| `in_progress` | `blocked` (`decision`) | headwork at the end of the item's analyzer, a worker on its own item (`via analysis`, move kind `analysis`, the link ended, section 15) |
| `blocked` (`decision`) by an analysis (the newest move into the block is of kind `analysis`) | `backlog` | user and orchestrator (`backlog later`, `backlog_later`), refused while a live task is linked; the link ended (move kind `later`, section 15); any other `decision` block (the runner's churn block, a worker's or a hand block) is refused |
| `in_progress` (an epic) | `done` | its explorer (`plan_finish`), only while none of its children is open; the link to the explorer ends |
| `in_progress` (no live task) | `in_progress` | user, orchestrator, headwork: a new task linked |
| `in_progress` | `done` | headwork: the task-end table |
| `backlog`, `in_progress`, `blocked` (not an epic, no live task) | `done` | headwork (`via named_by_pr`): a pull request of the item's project merged and names it as `backlog #N` in its title, body or a commit message (the tick reads each merged pull request once, event `pr-names-read`, and notes `named by merged pull request <url>`); `backlog reopen` undoes it |
| `done` (linked to a live task) | `in_progress` | headwork: the task, merged, opened another pull request; refused when the move names another task or the item's project has no task path |
| `done`, `blocked` (linked to a task that is over) | the same | headwork: the link ends (`Unlink`) |
| `in_progress` (an epic linked to the ending task) | the same | headwork: its explorer merged or closed, the link ends (`Unlink`, section 12) |
| `backlog`, `in_progress`, `blocked` with no live task | `done` | user (`backlog done`), orchestrator (`backlog_done`) An epic may be marked done this way too, also while a child is open; the board then hides it (`docs/dashboard.md`, section 7a) |
| `in_progress` | `blocked` | worker on its own item (`item_block`) and the user and orchestrator (`decision`, `event`); headwork (`task_lost`, `partial`); headwork (`decision`) on an epic, the runner's churn cap (section 13) |
| `backlog` | `blocked` | user and orchestrator (`decision`, `event`); explorer (`depends`, its epic's children); headwork (`depends`, `dep_cancelled`) |
| `blocked` (`depends`) | `blocked` (`dep_cancelled`), and back | headwork only, keeping the status before the block (section 11) |
| any open item with no live task | `blocked` (`paused`) | user (`backlog block --reason paused --note "<why>"`), orchestrator (`backlog_block`); never a worker (`item_block` does not offer it); a blocked item may be paused too, and its earlier block is kept in the event (see Paused) |
| `blocked` (`paused`) | the block before the pause, else the status before | user (`backlog unblock`), orchestrator (`backlog_unblock`); a worker's `item_unblock` and headwork are refused (`PausedByUser`) |
| `blocked` (`depends`, `dep_cancelled`) | `blocked` (`dep_paused`), and back | headwork only, keeping the status before the block (section 11) |
| `blocked` | the status before | user (`backlog unblock`), orchestrator (`backlog_unblock`), worker on its own item (`item_unblock`), headwork (none of them lifts a `paused` block, see the row above); from an analysis block it is the user's start after the review (section 15) |
| `blocked` (`task_lost`, `partial`) | `in_progress` | user, orchestrator, headwork: a respawn |
| `backlog`, `in_progress`, `blocked` with no live task | `cancelled` | user (`backlog cancel`), orchestrator (`backlog_cancel`, with a reason); explorer on its epic's `backlog` and `blocked` children (`plan_cancel`) |
| `done`, `cancelled` | `backlog` | user and orchestrator (`backlog reopen`, `backlog_reopen`), clearing `done_on` and `done_note` and ending the link (a done item may still be linked to its merged task) |

Refused: a worker touching an item its task is not linked to; an explorer outside its epic; anyone but headwork
finishing an item a live task works on; a cancel while a live task works on it, at the store (the ops-level cancel drops the
task first, see below); `cancelled` on a `done` item; the orchestrator cancelling without a reason; a move to the status the item already has (headwork turning a `depends` block
into `dep_cancelled` or back is a move to another block, not to the same one); a start or respawn, by anyone, while the item
has a dependency that is not done, a cancelled one or a paused one (`#N (paused)`); a pause of an item a live task works on (`TaskWorks`), or of an epic while a live task works on a child (`ChildrenWork`); an unblock of a `paused` block by a worker or headwork (`PausedByUser`).

What a task's end does to each `in_progress` item linked to it (`on_task_end`, applied by the store's `task_ended` to
every such item, inside the transition):

| Task becomes | Item |
|---|---|
| `merged` | `done` today, note `task <name> merged <urls>`; the link stays while the task lives (move kind `merge_finish`) |
| `closed` (the item never saw `merged`) | `done`, note `task <name> merged <urls>`, or `task <name>, no pull request` |
| `dropped`, `failed` | `blocked` (`task_lost`), note `task <name> dropped` or `failed`, back to `in_progress` on unblock, link ended; but `done` with the merged note when the task had merged pull requests (it took its merged item back for a later pull request) |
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
`backlog-moved` with the same `from` and `to`) (an unblock of a `task_lost` item returns it to `in_progress` with
no task, which `spawn --backlog` takes). A `cancelled` item is never touched. A move the guard refuses there is
logged as `backlog-move-refused` and never fails the task's transition.

Every allowed move carries its link and date effects (`ItemMove::link`, `ItemMove::dates`); the store only applies
them. A block note, a cancel reason or a done note over several lines is refused. A block note may not hold `[` or `]`
(it sits in the status tag), and a done note must pair its parentheses (it sits in the trailing `(done D: note)` group);
a cancel reason is never exported, so only its line count is checked.

### Paused

An item the user puts off on purpose is blocked with the reason `paused` (decision: `docs/decisions/2026-12-05-paused-items.md`). There is no
stored status for it: the item stays `blocked`, with a note and the status to return to (`status_before_block`). `BlockReason::is_pause()` and
`BacklogStatus::is_paused()` tell it.

- **Pausing**: `backlog block <id> --reason paused --note "<why>"` or the orchestrator's `backlog_block`. Only the user and the orchestrator
  pause. Any open item may be paused: in `backlog`, in progress with no live task, or blocked for any reason. A live task on the item refuses it (`TaskWorks`).
- **A blocked item that is paused**: the pause's `backlog-moved` event records `from_blocked_reason` and `from_blocked_note`. The unpause puts
  that block back, so a paused review is a review again and a paused lost task is a lost task again. Any other item returns to `status_before_block`.
  The pause and restore events carry `pause: true`, and the lookups of the newest move into a block (`latest_block_event`, `newest_block_move`)
  skip them, so the analysis block, a grill, a re-plan and lost-task detection read the same across a pause.
- **Epics**: pausing an epic pauses each of its open children not already paused, with the note `paused with epic #N`. A live task on a child
  refuses it (`ChildrenWork`) and the whole move rolls back. Unpausing the epic resumes exactly the children with that note; a child paused on its own stays paused.
- **Dependants**: an item that depends on a paused item goes from `depends` to `dep_paused` (note `#N paused`), by `settle_dependency_block`
  (section 11). A cancelled dependency beats a paused one, which beats an open one. Only direct dependants switch; an item waiting on a `dep_paused` item stays `depends`.
- **Resume**: `backlog unblock` (`backlog_unblock`, or the dashboard's Resume button) is the only way back, by the user or the orchestrator. A
  worker's `item_unblock` and headwork are refused (`PausedByUser`). There is no wake-up date.
- **Left alone**: no automatic handler touches a paused or `dep_paused` item. The guard refuses a start, an analysis, an early start and a respawn
  from them; the item runner, the resume, the epic runner and `backlog refine` skip them; the digest never shows them. One exception: a merged
  pull request that names `backlog #N` still finishes a paused item (`via named_by_pr`), because the work is delivered.
- **Older builds**: migration 0048 widens the check on `blocked_reason`; an older headwork refuses the migrated store (`SchemaTooNew`), and cannot
  import a `backlog.md` exported with `[blocked: paused ...]` tags.

### The groomed mark

`groomed` is a stored flag on a backlog item (migration 0049, `groomed INTEGER NOT NULL DEFAULT 0`), not a status
(decision: `docs/decisions/2026-12-05-board-five-columns.md`). It says that grooming has put the item in a wave the user approved, and it
makes the card a To Do card on the board; an item without it is an idea, no card, listed in the dashboard's Backlog tab (`docs/dashboard.md`, sections 7a and 7d). `BacklogItem` serialises it as `groomed: bool`.

- **Set**: when the user approves a wave, the orchestrator calls `backlog_edit` with `groomed: true` for each item of the approved
  wave or waves (`headwork:grooming`, step 6). By hand: `headwork backlog edit <id> --groomed on|off`, or `backlog_edit` `groomed`.
  The dashboard's Backlog tab has a To Do button per idea (`POST /api/items/<id>/groom`, `docs/dashboard.md`, section 8a) that sets it.
  Refused on a done or cancelled item.
- **Cleared**: by `unblock`, `later` and `reopen` (the item is sent back to grooming), and by finish, merge-finish and cancel, so no
  done or cancelled item keeps it. The `backlog-moved` event then says `groomed_cleared: true`. An item dropped from a wave, or sent
  back, gets `groomed: false` from the orchestrator.
- **Epics**: grooming an epic (the mark on the epic) puts its open children in To Do as `planned` cards (`waits for #N` while a
  dependency is open), like the children of a started epic; the children follow their epic and carry no mark of their own. The Backlog tab
  lists an ungroomed backlog epic's children nested under it.
- **Moot once a task starts**: an in-progress item is placed by its task, and a start keeps the mark.
- **No other effect**: statuses, block reasons, the digest, the item runner and the guard rows ignore it. It is not exported to
  `backlog.md` (no tag), and `backlog list` shows it as `groomed`.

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
  refused: the item is not open, or the orchestrator gave no reason), then cancel the item. A close that fails after
  the drop leaves the item blocked as `task_lost`; cancelling it again finishes the job.
- **Digest** (section 8): blocked items with the reason `decision`, `task_lost`, `partial` or `dep_cancelled` (never `paused` or `dep_paused`) show as
  `blocked #<id> (<reason>): <text> - <note>` after the dated items, and are in the digest's "Needs you"; `depends`
  and `event` blocks wait on something else and do not.
- **Kanban**: paused and `dep_paused` items sit in the Paused column (`docs/dashboard.md`).
- **Backlog tab**: the dashboard lists the ungroomed ideas (status `backlog`, no groomed mark) with project, owner and stage filters, an Add idea box
  and To Do, Analyze, Start and Cancel per row and for a selection (`docs/dashboard.md`, section 7d); the old drawer is gone.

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
| the user or orchestrator unblocks a `depends`, `dep_cancelled` or `dep_paused` block by hand while an edge is open, cancelled or paused | refused (`MoveRefusal::Dependencies`, naming the waiting ids such as `#4 (open), #3 (cancelled), #5 (paused)`), with no event; finish the dependency or remove the edge |
| a `decision`, `event` or other block with an open or cancelled edge is unblocked by hand | lifted, then settled at once to `depends` or `dep_cancelled`, so the item cannot start |

A start, respawn or relink (an item in progress whose task is no longer live, linked to a new task) is refused for any actor
while the item has a not-done, cancelled or paused dependency (a paused one counts as not done; `MoveFacts` `open_dependencies` and `cancelled_dependencies`; the
refusal names them), and so is the unblock of a `depends`, `dep_cancelled` or `dep_paused` block. The decision of what to block lives in
the pure `core::backlog::dependency_block`, and `WaitingDependencies` counts and names the waiting dependencies once for the
guard's facts and the refusal text. A dependency is added only to an item in `backlog`,
or blocked with `backlog` as the status to return to: a block out of `in_progress` (`task_lost`, `partial`, or a worker's
`decision`) takes none.

A block that is not `depends`, `dep_cancelled` or `dep_paused` is never lifted by a dependency: a `decision` or `event` block stays until it is lifted by hand, and then the dependencies are settled.
The user and the orchestrator change dependencies (`backlog depend`, `backlog undepend`, `backlog add --after`, and the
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
(section 13) starts the children as their dependencies finish; in an integration epic (section 16) a child may start before its
dependency is done.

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
item dependencies `--after` still works. In an integration epic (section 16) a child may start before its dependency is done, when
that dependency is code-done.

### Out of scope

The epic explorer and its `plan_*` tools came with P4 (section 12), and the epic runner that spawns children when their
dependencies are done with P5 (section 13), and the epic integration branch with section 16. The dashboard graph draws item
nodes and edges in its own change.

## 12. The epic explorer (P4)

Design: `S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`, section 2 (lifecycle steps 1, 2 and 6). Decisions:
`docs/decisions/2026-11-28-epic-explorer.md`. The plan fields are migration 0032's columns, with `merge` (0046) and `close` and
`effort` (0047; `docs/decisions/2026-12-04-flag-table.md`); a field left out takes the flag table's value
(`core::flags::defaults`) at the start. Migration 0033 adds `tasks.epic_id`, the explorer's role.

### Spawn: the epic's analyzer

P4 spun an epic up with `backlog start`, which spawned its explorer (`ops::epic::spin_up`, slug `epic-<id>-<words>`, plan
file under `epics/`). Since the idea flow (section 15) that path is gone: an epic's explorer is its analyzer, spawned by
`backlog analyze` like any item's (slug `idea-<id>-<words>`, plan file `<first [hooks] brief_writable root>/ideas/<id>-<words>.md`),
and `backlog start` of an analyzed epic spawns no explorer: the epic moves to `in_progress` and the runner starts its
children. The spawn records the epic on the task (`SpawnRequest::epic`, `tasks.epic_id`); with no `brief_writable` root the plan
file is `<home>/ideas/<id>-<words>.md` (section 15, "Stored first"). An epic P4 spun up keeps its `epics/` file (`<home>/epics/` with no root): the runner's re-plans and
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
explorer's task as the acting task and `actor_epic` its epic, logs its events with the task, and exports `backlog.md`.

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

The file on the brief's `Writes:` line, under the first `[hooks] brief_writable` root, so the existing grant lets the
explorer write, commit and push it (`explore-write`). It holds the goal, the children in order with why, the dependency
graph and open questions; the explorer sends it with `SendUserFile` and tells the orchestrator
`finished: plan <path>, N children`.

## 13. The epic runner (P5)

Design: `S:/Code/notes/backlog-workflow-v2-proposal-2026-11-27.md`, section 2 (lifecycle steps 3 to 5) and the churn cap of
section 10. Decisions: `docs/decisions/2026-11-28-epic-runner.md`. Migration 0034 adds `epic_replans` and
`epic_churn_blocks`.

### Where it runs

`spawn::pump` is `pump_queue` (the queue, as before), then `ops::items::run` (the item runner, section 17), then
`ops::epic::run`, so every caller of `pump` runs it: the tick's `queue` stage, a close's finish, `headwork queue`, resume
and the orchestrator's tools. An epic the item runner starts gets its children in the same pass. A spawn (`spawn_shaped`)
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
| a re-plan trigger (below) and `max_replans` re-plans already counted | churn: the epic is blocked `decision` |
| a re-plan trigger, and a re-plan child could never start (`child_refusal` refuses kind `explore` in the epic's project: main-only there, or an `extra_writable` entry covers it) | the epic is blocked `decision` with the note `re-plan cannot start: <reason>` and `epic-replan-refused` is logged; no child is added, and the digest shows the block |
| a re-plan trigger | a re-plan child is added and started in the same pass |
| a ready `explore` child not yet counted toward the churn cap, with `max_replans` re-plans counted | churn: the epic is blocked `decision`, so a chain of planned explorers is capped too |
| a ready `explore` child | it starts alone |
| otherwise | ready children start in export order while fewer than the cap of the child's own project (`epic_max_parallel`, else `max_parallel`) non-`explore` children of the epic are `in_progress` |

In an integration epic (section 16) a child blocked `depends` may also start early, on its one code-done dependency's branch.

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
on its own repository's default branch: it gets no base, no `## Branch` section and no epic-branch sync, and the epic's merge hold
and integration child do not concern it; a dependency of it never waits for the epic branch. `max_parallel` (default 3, 0 for no limit) counts children of every task kind but `explore`, including a child whose
task waits in `queued`. With `many_sessions` set, a pass starts at most `many_sessions` minus the sessions live at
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
error as its note (one line, at most 300 characters), which is a re-plan trigger. The spawn error is logged in `epic-runner-error` with the child either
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
`e<epic>-<child>-<first words>` (`core::backlog::child_slug`, then `-2`, `-3`). The brief is the stored one, else one made
from the child's text and notes and the epic's text (`core::backlog::child_brief`). The runner alone chooses a child's write
grant (`core::backlog::runner_brief`): every `Writes:` line of the brief is dropped (`plan_add` and `plan_edit` refuse one
already), and an `explore` child, spawned with `epic` set so it is an epic explorer with the `plan_*` tools, gets one
`Writes:` line naming the epic's plan notes file; any other child gets none.

### Re-plans

With no live explorer and no `explore` child holding the triggers (one that can actually start: ready in `backlog`, owned
by an agent, past `not_before`, with no refusal; or `in_progress`: `core::backlog::holds_triggers`, which the store's recheck
calls too), the step looks for a trigger, in this order:

1. children blocked `task_lost`, `partial` or `dep_cancelled` whose block caused no re-plan yet: the cause is the id of the
   `backlog-moved` event into that block, kept in `epic_replans.cause_event` with the child in `cause_item`, so an unchanged
   block triggers once and a child blocked again later triggers again. An `explore` child that can never start (the
   user's, refused, not yet due, or blocked: a lost re-plan, an explicit re-plan waiting `depends` on a lost child) holds
   nothing, and a blocked one's block is a cause like any child's;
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

The orchestrator's park notice (`park::orchestrator_park_prompt`) ends with one sentence naming every item in progress with
its task and state, so its recap is shaped by the work; the mechanical orchestrator recap (`recap::orchestrator_mechanical`)
gains a `## Backlog in progress` section, and the MCP `park` tool says the recap names them. The notice lists at most 20
items, then "and N more"; when the store cannot be read it says so, with the error, instead of leaving the sentence out.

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
   item with a stored brief, whose `respawns` is 0 is respawned once, unless its lost task was dropped on purpose, by the user or
   the orchestrator (the cause is the recorded drop, `Store::task_was_dropped`, an event of the task's transition to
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
   (with the note and why no task was started), started by the runner, dropped because the item ended, and errors. Then
   the orchestrator is resumed with the file. Nothing in this step fails the resume; errors are listed in the section,
   and a failed append is logged as `resume-summary-error` while the orchestrator is resumed all the same.
   `ResumeReport.backlog` carries the same lists.

The orchestrator's rules say to read `## Backlog` after a resume and to spawn a "needs a respawn" item only on the
user's word. Respawn applies at resume only; a task lost during normal running keeps its `task_lost` block (and its
epic's re-plan) as before (`docs/decisions/2026-11-28-resume-respawn.md`).

The request of a respawned plain item and of a runner child is built by one function (`planned_request` in
`ops/epic/runner.rs`): the planned kind, model and review level over the fallbacks (a child's defaults; a plain item's
old task), one flag decision for a planned review (`planned by the epic explorer`) and a free slug.

## 15. Ideas and analysis (idea flow F1, F2)

Design: `S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`, sections 2, 3, 6 and 11, with the user's answers at its
end (Q1: every idea goes through Analyze first; Q5: no limit on analyzers, no `[analysis]` config key, superseded on 2026-12-08
by the analysis runner's `[dispatch] max_analyzers`, default 1, section 17a). Decisions:
`docs/decisions/2026-11-29-idea-flow-f1.md` and `docs/decisions/2026-11-29-idea-flow-f2.md`. No store migration: every fact
below is a column that exists or an event the store already logs. The dashboard columns come later.

### Stages and their stored facts

| Stage | Stored as |
|---|---|
| Idea | `backlog`, never analyzed: no `backlog-moved` event of kind `analysis` names it |
| Analyze | `in_progress`, linked to its analyzer by a move of kind `analyze` (`MoveVia::Analyze`); the analyzer's `tasks.epic_id` is the item |
| Review | `blocked` (`decision`, note `analysis ready: task <name> ended` after a forced close), moved there by a move of kind `analysis`. `analysis_finish` passes through it (note `analysis ready: <verdict>, <pick>`) and carries out the pick in the same transaction, so a grilled item never waits here |
| Ready (parked) | `backlog`, analyzed: moved back by a move of kind `later` (the user's later, or a Park at the grill right after the analysis block), or analyzed before and reopened |
| Dropped | `cancelled`, analyzed, done note `dropped at the grill`: a Drop at the grill, cancelled right after the analysis block (an epic with its open children) |
| Started | `in_progress`, linked to the task spawned from the stored plan, or (an epic) run by the epic runner: after the user's start from Review, or a Go at the grill right after the analysis block (backlog #387) |

An item is **analyzed** (`Store::item_analyzed`, the guard fact `MoveFacts::analyzed`) when a `backlog-moved` event of kind
`analysis` was ever logged for it, when it has a parent (an epic's child: its epic's plan is its analysis), or when it is the
user's own (`For you`: it is never analyzed, and the user starts it to say they work on it). Analyzed stays true for good:
the event stays in the log, so a later, a text edit, a cancel and a reopen all keep it.

### Stages as the orchestrator reads them (idea flow F6)

The board's columns map onto the rows above: To Do (groomed, and the planned children of a started epic), In progress (analyzing,
queued, working, pull request open, merged and closing), Needs you (blocked `decision` and the other blocks that wait on the user and can be acted on from the page),
On hold (blocks that wait on something else, parked and task-less items) and Paused (paused and `dep_paused`); an open item not groomed is an idea, listed in the
Backlog tab and no card; Done leaves the board. The orchestrator rule: it adds the user's ideas with `backlog_add`, and analyzes (`backlog_analyze`) or
starts one only on the user's word. Since 2026-12-08 the analysis runner (section 17a) analyzes each new agent idea by itself, one at a time; the
orchestrator does not duplicate it. The analyzer itself pushes the user and asks at its grill (below), so the orchestrator
pushes nothing when `analysis_finish` lands; the skills `headwork:grooming` and `headwork:planning` hold the steps, the
rule keeps one line, as the hook limit leaves it little room.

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
| `backlog`; `blocked` (`decision`, `task_lost`, `partial`) | `in_progress` with `via analyze` | user, orchestrator; refused with `TaskWorks` while a live task is linked, `NoProject`, `Dependencies` as a start | `analyze` (links the analyzer) |
| `backlog`, never analyzed | `in_progress` with `via analyze` | headwork: the analysis runner (section 17a); an analyzed item and a re-analysis from a block are `NotAllowed` to it; `TaskWorks`, `NoProject`, `Dependencies` as above | `analyze` |
| `backlog` (never analyzed) | `in_progress` with `via plain` | user, orchestrator: refused, `NotAnalyzed` ("it was never analyzed: run `backlog analyze` first, or spawn a task for it with `spawn --backlog`") | |
| `backlog` | `in_progress` with `via spawn`, or by headwork | as section 10 | `start` |
| `in_progress` | `blocked` (`decision`) with `via analysis` | headwork when the ending task is the one linked to it (`linked_to_actor`), the analyzer on its own item (`analysis_finish`) | `analysis` (ends the link) |
| `blocked` (`decision`) by an analysis (`MoveFacts::analysis_block`: the newest move into the block is of kind `analysis`, `Store::analysis_blocked`) | `backlog` | user, orchestrator; refused with `TaskWorks` while a live task is linked; any other `decision` block (the runner's churn block, a worker's or a hand block) is `NotAllowed` | `later` (ends the link) |
| `blocked` (`decision`) by its own analysis (`analysis_block`, and the block's move names the acting task: `MoveFacts::made_analysis_block`) | `backlog` with `via grill` | the analyzer (`Worker`), a Park at the grill; refused with `TaskWorks` while a live task is linked | `later` |
| the same | back to its status before the block (`unblock`, `in_progress`) with `via grill` | the analyzer (`Worker`), a Go at the grill, only while the acting task's newest pick on the item since its analyze move is Go (`MoveFacts::grill_go`, read from the `analysis-picked` events in the move's own transaction), else `GoNotPicked`; `TaskWorks` as above | `unblock` |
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

`backlog analyze <id>... [--note N]` and the orchestrator's `backlog_analyze` `{ids, note?}` analyze each item on its own
(`ops::backlog::analyze`); one refusal does not stop the others, and each result names the spawned task and the plan file,
or the refusal. Refused before anything moves: an item of an epic (`#N belongs to epic #P's plan`), the user's own item
(`For you`) and an item of a project headwork does not run; then the guard (`via analyze`, checked before the spawn and made after it). A `note` (a re-analysis,
the user's words) is quoted in the brief and appended to the item as a note line once the analyzer is spawned, so a refused
item keeps its notes.

The analyzer is an `explore` task (the kind's model and silent close), slug `idea-<id>-<first words>`
(`core::backlog::analysis_slug`, `-2`, `-3`, ... when taken), `tasks.epic_id` = the item (`Store::set_task_epic` takes any
item that has no parent), spawned through `ops::epic::spawn_with_brief` (the brief file in `<home>/incoming`, removed after
the spawn, then `spawn_linked`). Its brief (`core::backlog::analysis_brief`) has the goal line `Analyze backlog item #<id>
(<project>): <text>`, the item's notes, the user's words, a `Writes:` line naming the plan file
`<first brief_writable root>/ideas/<id>-<first words>.md`, or `<home>/ideas/<id>-<first words>.md` with no root (`ops::epic::IDEAS_DIR`,
`notes_file`, `plan_file_name`), and says: analysis
only, read only on code; a previous analysis may be in the file (update it); `analysis_finish` writes the fixed headings
and the analyzer writes free sections; one task: `analysis_brief`; several: `analysis_split`, then `plan_add` and
`plan_depend`, never `plan_finish`; not worth doing: verdict `reject`; then the grill (below), `analysis_finish`, commit and
push the plan file (only under a root; the home file is never committed), `SendUserFile` of the finished file, one line to the orchestrator, `done` (refused before `analysis_finish`); no `Backlog` or `Close` ask.

**Stored first.** The store is the source of truth for an analysis; the plan file is its draft. `analysis_finish` renders the
file, then stores it as the item's `plan` output (title `Analysis plan`) with the fixed fields in its `meta`: `summary`, `verdict`
(the line, e.g. `epic: 3 children`), `estimate`, `questions`, `answers`, `pick` and `children` (`{id, title}`). Its `path` and
the export to `<root>/ideas` exist only when a root is set; with the home fallback nothing is exported, committed or pushed.
`previous_digest` (the re-analysis brief), the dashboard's `plan_view` and `spawn_planned` read `meta` first and parse the
headings of the output or the file for an output stored before. A started task's brief names the item and the output id, and
the file path only when it was exported (`docs/decisions/2026-12-06-analysis-stored-first.md`).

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
| `analysis_brief` `{brief, kind?, model?, review?, merge?, close?, effort?}` | stores a plain item's plan for a single-task verdict through the same edit as `plan_edit` (`edit_for`, the analyzer's task on the event), under `plan_add`'s field checks (`PlanFields::checked_as`: no `Writes:` line, the kind a slug), but not the epic runner's
kind policy: any kind the item's start spawns passes (`ops::backlog::planned_item_project`, shared with `spawn_planned`; a
main-only kind runs in the main checkout, `kinds` does not apply); kind `code` when absent. Refused for an epic ("plan its children with `plan_add`") |
| `analysis_split` `{}` | `Store::make_epic`: the item becomes an epic once and never back; a stored brief stays. The `plan_*` tools reach the analyzer from then on |
| `analysis_finish` `{summary, verdict, estimate, questions?}` | checks the report (`core::backlog::AnalysisReport`: summary and estimate not empty, at most 5 questions left for later, none empty, no `## ` line) and the verdict (`check_verdict`), refuses with `grill-unasked:` until the user's pick at the grill is recorded, refuses Go with verdict `reject`, writes the plan file (with `## Answers`), then in one transaction (`Store::finish_analysis`) cancels an epic's open children for a Drop, blocks the item `decision` with the note `analysis ready: <verdict line>, <pick>` by a `Worker` move `via analysis` and, for Go, unblocks it to `in_progress`, for Park, moves it to `backlog` (`later`) or, for Drop, cancels it (reason `dropped at the grill`), all `via grill`; exports; and after a Go starts it as the user's start from Review does (below). Returns the item, the verdict line, the plan file, the pick, the new status, `spawned` after a Go of a plain item, `spawn_failed` when its spawn failed, and `next` (where the item went, then "commit and push the plan file, send the finished plan file again with SendUserFile, send the orchestrator one line, then call `done`") |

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

Before `analysis_finish` the analyzer grills the user (backlog #386, `docs/decisions/2026-12-03-analyzer-grill.md`): it
sends the draft plan file with `SendUserFile`, asks its open questions in batched `AskUserQuestion` rounds (at most 4
questions of up to 4 options per ask, follow-ups until none remain), each ask after its own `PushNotification` (the guard
rule `ask-push` counts a push within 600 s), and ends with one single-select question whose header is exactly `Go`
(`core::backlog::GRILL_HEADER`) with the options `Go`, `Park` and `Drop`, the recommended one marked ` (Recommended)`,
asked alone when it has no questions. On a `reject` verdict it recommends Drop or Park, never Go. After `analysis_finish`
it sends the finished plan file again with `SendUserFile`.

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

`Store::grill_replies` and `Store::grill_pick` (the newest `analysis-picked`, null read as none) read only events after the
newest move of kind `analyze` that linked the task, so a re-analysis grills again. No store migration. `analysis_finish`
writes `## Answers` from the stored answers: a numbered list `N. <question> — <answer>` (an em dash between spaces,
`core::backlog::ANSWER_SEPARATOR`) without the `Go` question, or `none`, then `Pick: <go|park|drop>`. Go with verdict
`reject` is refused ("the user picked Go: change the verdict to single or epic, or ask again"). The pick decides what
follows the analysis block, all in one transaction (`Store::finish_analysis`: the block, then an epic's children, then
the pick's move):

| Pick | The item |
|---|---|
| Go | started (backlog #387, `docs/decisions/2026-12-04-auto-start-after-go.md`): unblocked back to `in_progress` by the analyzer's grill row `via grill`, which the guard allows only with the recorded Go (`grill_go`). After the commit headwork (`Actor::Hook`, since a worker links no task but its own) starts it through the helper the user's start from Review uses (`ops::backlog::start_analyzed`): a plain item spawns its task from its stored plan (`spawn_planned`: the plan's flags over the flag table, linked `via spawn`). An epic is only moved: the epic runner holds while a live task records the epic (`explorer_live`), so its children start at the queue pump after the analyzer's `done`. A spawn that fails after the move is said in `spawn_failed` and `next` and never fails the call: a plain item stays `in_progress` with no task, and `backlog start` spawns it |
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
(below). A force close or a drop by the user or the orchestrator stays unguarded, and the analyzer's end then puts the item
in Review, or blocks it `task_lost` for a re-analysis, as below. Without the plugin a session has no MCP tools, so no
`analysis_finish`: the guard does not hold there, the analyzer closes with `headwork close` and its end puts the item in
Review. Its rules, baked into the brief at the spawn, are already the analyzer's section: the spawn request carries
`Explored::Analysis` (`ops::spawn::SpawnRequest::epic`), because the analyze move links the task only after the spawn.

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
for the user's start (only a recorded Go at the grill starts it, through `analysis_finish`). An analyzer's `done`, `partial` or not, is refused while its item is under analysis
(`analysis-unfinished`), so it never blocks its item `partial`; only an end without `analysis_finish` (a forced close, a
drop, a session without the plugin) reaches this table.

### Review: start, re-analyze, later, cancel

- **Start** of an item in Review is `backlog unblock` (`backlog_unblock`): `ops::backlog::unblock` sees that the newest
  `backlog-moved` into the block is of kind `analysis` (`Store::analysis_blocked`), unblocks the item to `in_progress`,
  then an epic runs the queue pump, so the epic runner starts its ready children, and a plain item spawns its task from its
  stored plan (`ops::backlog::spawn_planned`, a relink with `via spawn`). A spawn that fails after the unblock is said in
  the result (`spawn_failed`); the item stays `in_progress` and `spawn --backlog` links a task to it. Any other block
  unblocks as before.
- **Re-analyze** is `backlog analyze` of the item while it is blocked `decision`, `task_lost` or `partial`.
- **Later** is `backlog later <id>` (`backlog_later`): an analysis block to `backlog`, the link ended; refused for any other
  block.
- **Cancel** is `backlog cancel`, as before.

`backlog start` (`backlog_start`) on an analyzed item in the backlog (after a later) does the same as a start from Review:
an epic moves to `in_progress` with no explorer (its plan exists) and the pump runs; a plain item spawns from its plan. An
epic's child is refused (`#N belongs to epic #P: its runner starts it once the epic is started`) unless the runner skipped it
(`child_refusal` refuses it: a kind outside `[epics] kinds`, `review`, `silent`, main-only or `extra_writable` in its project) and
an agent owns it: then the user's start spawns its task from its stored plan, linked to it, whatever the epic's state. A plain item spawns
from its stored plan, else (no `analysis_brief` stored) the kind's defaults and a generic brief: `planned_request` (the epic
runner's request builder) with the planned kind (`code` when unset), model, review level, close, effort and merge, the
flag table's for any left out, slug
`item-<id>-<first words>` (`core::backlog::item_slug`), no epic recorded, the stored brief or, when it is empty,
`core::backlog::item_brief` (its text, notes and the analysis file to read first), through `runner_brief`. The analysis
file is named as read-only context and never put on a `Writes:` line (a planned `Writes:` line is dropped); an `explore`
task, which needs a report path, writes `<analysis file stem>-report.md`. A start of an item never analyzed is refused
(`NotAnalyzed`); a `For you` item only moves, as before.

At a resume, an item whose lost task was its analyzer is never respawned: it stays blocked `task_lost` and the summary lists
it as "its analyzer was lost; re-analyze it" (`NotRespawned::Reanalyze`).

**Retry** (`ops::resume_backlog::retry`, the dashboard's Retry, `docs/dashboard.md`, section 8a) is the user's respawn of
an analyzed plain top-level item blocked `task_lost` or `partial`: the resume's own respawn (brief from the stored plan,
"Before the restart" handoff, undo of a half-spawned task, `count_respawn`), without the resume's respawn cap or its rule
for a dropped task (the user's retry overrides a drop), counted all the same. Who may be retried is the pure guard
`core::backlog::retry_refusal`: it refuses an item not blocked by a lost or partial task, an epic's child (its runner
respawns it), an epic, an item whose lost task was its analyzer (re-analyze it) and an item never analyzed whose lost task's brief file is gone. An item never analyzed (a task spawned straight from a brief with `spawn --backlog`) is retried from that brief: with no stored plan, `item_plan` reads the lost task's `brief_path`. The dashboard's Start is `ops::backlog::start_or_approve`: the unblock above for an analysis under review, else
`backlog start`. Retry is `headwork backlog retry <id>` and the orchestrator's `backlog_retry`; they call the same op and refuse as it
does. An op's refusals are a typed `ops::refusal::Refusal`, which the dashboard answers as 409; an error of any other type is a 500.

### Item to epic

`Store::make_epic(id, actor_task, by)` makes an item an epic once and never back, in one transaction: the pure guard
`core::backlog::check_make_epic` allows it only for a plain item (`ItemKind::Item`) with no parent, `in_progress`, whose
acting task is its analyzer, and refuses with a named reason otherwise (`AlreadyEpic`, `Child`, `NotUnderAnalysis`,
`NotItsAnalyzer`); it logs `backlog-kind` (`item`, `from: "item"`, `to: "epic"`, `task`). The analyzer's `analysis_split`
calls it.

### The orchestrator and its skills

`rules/orchestrator.md` and the skills `headwork:grooming` and `headwork:planning` follow this model: they read the stored
status, owner and dependencies (no class table), order items with `backlog_depend` and epics, and never analyze or start
on their own: ideas are added with `backlog_add`, and `backlog_analyze` and `backlog_start` run on the user's word (the
analysis runner, section 17a, analyzes new ideas by itself; the orchestrator does not duplicate it). The
analyzer tells the user itself at its grill (section 15, "The grill"), so the orchestrator pushes nothing when an analysis
lands; grooming only batches the Start, Later, Re-analyze or Cancel choice for Review items in its one ask
(`plugin/skills/grooming/SKILL.md`, section 2; `docs/decisions/2026-11-29-skills-follow-backlog-v2.md`,
`docs/decisions/2026-12-03-analyzer-grill.md`).

### CLI and tools

```bash
headwork backlog analyze <id>... [--note N] [--json]   # spawn an analyzer for each item
headwork backlog later <id> [--json]                    # Review back to the backlog
headwork backlog unblock <id>                           # from Review: start the item
headwork backlog start <id>                             # an analyzed item in the backlog: start it
headwork backlog start --now <id>                       # an item never analyzed: spawn its task at once (Start now)
```

#### Start now

`backlog start --now` (the dashboard's `Start now`, `docs/dashboard.md`, section 8a) is the user's go on an item that was
never analyzed. It takes a plain top-level item of an agent in the backlog and refuses an epic, an epic's child, the user's
own item and one already analyzed (a plain `start` takes that one from its plan, unchanged). The task kind is the plan's, else
`code`, and must be listed in `[dispatch] start_now_kinds` (default `["code", "explore"]`); any other kind is a typed
`Refusal` (409 in the dashboard), so an operational or review task is never spawned without an analysis. The flags are the
user's own, stored on the ticket when it was added or edited (`model`, `review`, `close`, `merge`), and the flag table's
(`core::flags::defaults`) for each left out. The brief is the stored one, else `item_brief` with no analysis. The move into
progress is `MoveVia::StartNow` with the reason `start now: the user's go, no analysis`, and a planned review is recorded in
the task's flag decision as decided by `user`. The analyzed path is not changed.
The orchestrator's `backlog_analyze` `{ids: [int], note?: string}` and `backlog_later` `{id}` return the same JSON as the
CLI's `--json`.

## 16. The epic integration branch

Design: `docs/decisions/2026-11-29-epic-integration-branch.md`. Migration 0035 adds `epic_branches` and `task_bases`. The point:
of the time a dependent waits on its predecessor, review and disputes take most, CI and merge little. So a dependent may start
before its predecessor's review is over, and the parts of an epic merge into one epic branch instead of master. A task outside an
epic, and an epic that cannot take it, behave as in sections 11 and 13.

### Which epics

`integration` (default `true`) turns it on. `ProjectConfig::takes_integration` says whether a project can: it creates its
worktrees with the built-in command, or with a `worktree_new` template that uses `{base}`, the ref a new branch starts from
(`TaskVars.base`; without a base of its own it expands to the main checkout's `HEAD`). Any other project runs its epics as before,
so a template that cannot start a branch from a given ref never puts a part on the wrong base. An epic is an integration epic from
the first start of one of its children that is not `explore`: that start creates the epic branch. Once it has its branch it stays
one, even when `integration` is turned off later, so its parts keep targeting the epic branch. An epic that started a part before it had a branch (one already running when this
arrived) keeps running as before; a part counts as started when a task is linked to it or ever was (a `backlog-moved` event names one), so a cancelled or lost one still counts; a child the user marked done with no task does not.

### The epic branch

One branch per epic, named `epic-<id>-<first words of the text>` (`core::backlog::epic_branch_name`; `epic-<id>` when the text has no
word). The runner creates it from `origin/<default branch>` after a fetch, pushes it, and records it in `epic_branches`. Nothing is
ever committed on it directly: it moves only when a part's pull request merges. The guard's default-branch rules do not cover it.
When the branch cannot be created (fetch or push failed), the epic starts nothing in that pass and logs `epic-runner-error`.

### A part's branch and pull request

A part is a child that is not `explore`. It is a task as before, its branch its slug. It starts from its base, kept in
`task_bases`: the epic branch, or the branch of the one dependency it starts on early. The worktree is created from `origin/<base>`
after a fetch, and the review of a part diffs against `origin/<base>`, so it never reviews a predecessor's commits as its own.
Its brief carries a `## Branch` section, and its pull request targets the epic branch: `gh pr create --base <epic branch>`. A
`gh pr create` in a part without that `--base` is refused by the guard rule `epic-merge-hold`.

A part's merge moves the epic branch, never master, and ships no release. The task reaches `merged` as before, when its pull
request merges into the epic branch, and its item is `done` then. In an integration epic `done` means "merged into the epic
branch".

### When a dependent starts early

A child blocked `depends` is claimed early (`Store::claim_epic_child_early`, a move `MoveVia::EarlyStart`, headwork's own guard row)
when every dependency is `done` except at most one, and that one is code-done:

| Fact | Required |
|---|---|
| its task | `in_review` |
| its pull request | open |
| its `check.sh` gate runs | the newest exited 0 (`core::backlog::gate_passed`; a task that ran none counts as passed: the worker rules require the quick gate before every push; a run of another command, such as one crate's tests, neither fails nor clears it) |

The child starts from that dependency's branch. With two or more dependencies not done it waits: a branch has one start point.
`EpicChild::deps` carries each dependency with its code-done state and branch, and `core::backlog::epic_step` stays the one
decision. The claim moves the child from `blocked` to `in_progress` only while these facts still hold. An `explore` child and the
integration child never start early, and neither does a child with a dependency outside its epic: it waits until its
in-epic dependencies are done, then starts from the epic branch after the sync. The predecessor's review goes on alongside.

### Fixes and rebases

Review fixes land on the predecessor's own branch and reach the epic branch when it merges. When the dependency an early part
started on becomes `done`, the tick's `epics` stage moves the part's base to the epic branch (`Store::move_base_to_epic`), logs
`epic-rebase-due` and types a notice into the part's pane: rebase onto `origin/<epic branch>` (the predecessor's commits, with its
fixes, are in it then) and push with `--force-with-lease`. The notice is sent once per base change (`task_bases.notified_base`), and marked sent only after it was typed into
a live pane: a part with no live session keeps it pending and gets it at the first tick where its pane is there.

The epic branch stays off the default branch until the integration child. Once per epic and pass, after `epic_step` decided the
starts and before they run, the runner looks at the plain starts of parts with a done dependency outside the epic whose code is on
the default branch (`ChildDep::reached_default`, the one predicate that decides "outside the epic" and "on the default branch"). When
there are any, it merges `origin/<default branch>` into `origin/<epic branch>` itself unless it is an ancestor already
(`Worktrees::sync_branch_with_default`): in a detached worktree beside the main checkout (`<main>-epic-sync-<epic>`, built from
the project's `worktree_path`, removed whatever the outcome), with the checkout's own git identity (a missing name or email falls back to `headwork <headwork@headwork.invalid>`, never overriding a configured one), pushed
never forced, and logs `epic-branch-synced` (epic, children, branch, default, head). A merge conflict is aborted, leaves the epic
branch as it was, and blocks each such child `decision` through `MoveVia::EpicSync` (back to the backlog on unblock) with the note
`epic branch could not take <default>: merge conflict`; a block that is refused is logged once and retried on the next pass. Any
other failure (fetch, push, git) never propagates: it is logged as `epic-runner-error` with the epic and no child, once, and only
the starts that needed the sync wait for the next pass; the others start. A dependency outside the epic that is a child of another
epic with an integration branch has not reached the default branch even when it is `done` (`ChildDep::on_default`): a part that
depends on it is skipped with the reason `waits for #N to reach the default branch` (logged once) until that epic is done. A done child of an integration epic that is cancelled never reaches it: the store counts it as cancelled in the dependency-block facts, and a move of an epic settles the dependants of its children, so a dependant is blocked `dep_cancelled` (a re-plan trigger).

### Failure, cancel, blocker: the merge hold

A part that started early is never stopped. It may investigate, build and open its pull request. It may not merge. The guard rule
`epic-merge-hold` refuses `gh pr merge` in a part of an integration epic, with the reason named (`core::backlog::merge_hold`,
checked in this order):

1. a dependency of its item is not `done` (failed, lost, cancelled, blocked, or still in review);
2. it adds a store migration and the epic's migration belongs to another child (never for the integration child, which renumbers
   the epic's one);
3. it is the integration child and an important review finding of any task of the epic is unresolved (`open`, `fix-rejected` or
   `asked`), or another child of the epic is open;
4. the pull request's checks are not green, for a part and the integration child alike: a failing check or a running one holds,
   naming the checks (wait with `gh pr checks --watch`); a check list that cannot be read holds; a pull request that reports
   no check at all holds only while the task's checkout has CI workflows (`.github/workflows/*.yml`: CI has not registered
   its runs yet), and does not hold for a project without CI. The hook reads the checks only at a `gh pr merge`
   (`docs/decisions/2026-11-30-epic-stage-checks.md`). GitHub's `gate required` ruleset covers `master` only, so extending it
   to `epic-*` branches is a repository setting for the user.

A failed or cancelled predecessor blocks its own item as before (`task_lost`, `dep_cancelled` on its dependants), which triggers the
epic's re-plan (section 13). The re-plan explorer sees the children that started early on it in progress, held from merging, and
decides whether they are rebased elsewhere or cancelled. Like every guard rule, `epic-merge-hold` is in shadow mode until `hooks.enforce`; the tick's
`epics` stage backs it with the standing finding `epic-merged-early` for a part merged while a dependency was not done.

### One store migration per epic

The grooming rule "one store migration in flight per project" holds for tasks outside epics. An integration epic holds one for its
whole epic. The project names its migrations folder with `migrations` (a project key, also an overlay key: `.headwork.toml` may set
it when the machine config does not; headwork's is `crates/store/migrations`). The tick records, for each live part, whether its
branch adds a file there against its base (`task_bases.adds_migration`). The first part seen adding one holds the epic's migration
(`epic_branches.migration_item`, `Store::claim_epic_migration`). A second part that adds one gets the finding
`epic-migration-second` and the merge hold above. The integration child renumbers the migration after the newest on master when
master moved on, so it is never checked for migrations itself, a file a part's branch took from the default branch (one the default branch has already) is not the part's own, and its review diffs against the default branch, not the epic branch.
The slot is released (`Store::release_epic_migrations`, run by the tick before the claims) only when the holder is cancelled,
blocked `task_lost` with no live task, or `done` or blocked `partial` (its migration may have merged into the epic branch) while the epic branch itself adds no file in the migrations folder
against `origin/<default>` (one per-epic read through the `BranchDiff` adapter, filtered as a part's is, after the tick's per-project fetch). A holder whose branch
stops adding a migration while it is still open (a respawn, a merge commit whose three-dot diff is empty) keeps the slot, and a read
that fails is a tick error that keeps it.

### The final merge

The integration child exists from the epic's first part start: when the runner (or a hand start) creates the epic's branch it also
adds the integration child (kind `code`, text `Integrate epic #N into <default branch>`, depending on every open child;
`core::backlog::integration_text`) and records it in `epic_branches.integration_item`. An epic whose branch has no integration
child (made before this) gets one at its next part start. Children added later (`plan_add`, a re-plan child) that find it in the
backlog or blocked become a dependency of it, so it waits again; when it is already in progress the child is added and the
open-children case of the merge hold keeps its merge back. It never starts before the plan is complete: it does not count as an
open child for the "plan complete?" re-plan (`trigger`), so once every stage is done the runner still adds the re-plan child, the
integration child waits on it, and the re-plan child is the newest child when it ends, which says the plan was checked.

`plan_finish` on an integration epic does not finish it. It finishes only the explorer's own child and answers that the epic
already merges through the integration child (an epic with no integration child yet gets one then, as before). The runner starts
the integration child like any child once its dependencies are done. Its task branches from the epic branch, renumbers a
colliding migration, runs the full gate, opens one pull request into the default branch, waits for the full CI and merges. Its
review level is `integration_review` (default 1; 1 or 2, never skipped), decided by `judged` with the reason `the epic's
integration review` (`INTEGRATION_REVIEW_REASON`). When its item is `done`, `EpicStep::Finish` finishes the epic (`done`, note
`merged into master`) instead of firing a "plan complete?" re-plan. One release ships, at that merge.

One integrator only: the runner and the hand path (`spawn --backlog`) refuse to start the integration child while another live
task works on the epic branch (a worktree on it, or a base recorded for the epic; a merged or closing task does not count) or an
open pull request has the epic branch as its head (`integration_start_hold`). The runner skips it (one `epic-child-skipped` event
naming the task or pull request), the hand path refuses naming it. The pull request comes from `gh` run in the project's main
checkout, only when no task is live; when `gh` cannot answer (no GitHub remote, not signed in) no pull request is assumed.
Decision: `docs/decisions/2026-11-30-integration-child-from-the-start.md`.

### Park and resume

`epic_branches` and `task_bases` are store rows, so a park keeps them. A respawn at resume and a re-plan child compute their base
afresh by the rules above. Section 14 is otherwise unchanged.

### The store

| Table | Holds |
|---|---|
| `epic_branches` | per epic: `project`, `branch` (unique), `integration_item`, `migration_item`, `created_at` |
| `task_bases` | per task: `epic_id`, `base_branch`, `dep_item` (the dependency it started on), `adds_migration`, `notified_base`, `created_at` |

Store functions are in `crates/store/src/integration.rs`, the pure rules in `crates/core/src/backlog/integration.rs`.

### Linking stages by hand

An item joins an epic after it was added with `backlog edit <id> --parent <epic>` (MCP `backlog_edit` with `parent`; `0` or
`--no-parent` leaves the epic). The guard is `backlog add --parent`'s ([`check_parent`]): the parent is an epic that has no
parent, an epic takes none. An item that already has a task with a `task_bases` row is not re-parented. An item that joins
an epic with an integration child holds it as a new open child.

`spawn --backlog <id>` of a child of an integration epic (not `explore`) takes the runner's path: it creates the epic branch
when none exists, records the task's base, and appends the `## Branch` section to the brief. A child blocked `depends` starts
only when the runner would start it early (one code-done dependency, the rest done); any other open dependency refuses the
start as before. `spawn --after <task>` between two children of one integration epic is refused: item dependencies order
them (`backlog depend`). The epic branch is not synced with the default branch by a hand start. Decision:
`docs/decisions/2026-11-30-epic-linking.md`.

### Per-project epic mode and "integrate now"

`[projects.<p>] epic_max_parallel` and `epic_integration` (also readable from the project's `.headwork.toml`, where the machine
config wins) override `max_parallel` and `integration` for that project's epics. `epic_max_parallel = 1` is model B: one
live stage per epic, no early start, and, unless `epic_integration` says otherwise, no integration branch, so stages merge
straight to the default branch. Only the project's own key means model B: a machine-wide `max_parallel = 1` caps
stages but keeps the integration branch. The runner and the hand path read the same values (`EpicsConfig::max_parallel_for`,
`integration_for`); `spawn --backlog` of a second stage of an epic that runs one at a time is refused, naming the live stage.

`headwork backlog integrate <epic>` (MCP `backlog_integrate`) ships an integration epic in parts: in one transaction the epic's
open children (backlog or blocked, so a stage the user holds moves too) go to a new follow-up epic in progress (parent
re-linked, dependencies kept), and the integration child is added with no open child to wait on, so it merges the stages done so
far. Refused when the epic has no branch, no stage is done, a stage is in progress (it runs on the epic branch), an explorer is
live, or the integration child started or is done. An integration child the epic has, not started (in the backlog, or blocked
for its dependencies), is kept: the moved children drop out of its dependencies and it is the one that merges. A cancelled one is
replaced. Decisions: `docs/decisions/2026-11-30-per-project-epic-mode.md` and
`docs/decisions/2026-11-30-integration-child-from-the-start.md`.

### Risks accepted

Rework: a finding on a predecessor can invalidate a dependent's work; the rebase notice and the merge hold keep it out of the epic
branch until the predecessor is done. One large release: a bad final merge breaks the running orchestrator; the integration review
and the full CI are the guard, and `headwork update --to <tag>` rolls back.

## 17. The go and the item runner

Decision: `docs/decisions/2026-12-08-stored-go-item-runner.md` (it replaces `docs/decisions/2026-11-29-night-list.md`).
Migration 0052 adds `backlog_items.go_at`, carries every item the old night flag marked over as a go, then drops
`night_ok` and the `night_switch` table.

An item with a go (`go_at`, the time the user said go) is one the user approved to start without anyone. There is no
night, window or switch: the go is one stored fact. Only the user sets it: `backlog edit <id> --go on|off` in their own
terminal, or the dashboard's Go. It is refused from the orchestrator, from workers and over MCP (`backlog_edit` has no
go field). Setting it on an item never analyzed is refused, naming `backlog analyze`: such an item can never start, and
its analysis would clear the go anyway. `backlog list --go` (the `go` filter of `backlog_list`) shows only items with a
go, a list line carries the fact `go`, and the JSON carries `go_at`. It is never exported to `backlog.md`.

### What starts

A pick needs an item in `backlog` or in an analysis block; a paused or `dep_paused` item is never picked (section 10, Paused).

While the machine is in `normal` mode, `spawn::pump` (queue, then the item runner `ops::items::run`, then the epic runner;
so the tick, `headwork queue`, a close's finish and resume all run it) starts ready items with the go, at any hour, in the
backlog's order (`position`, then id; the user sets it by drag in the dashboard, `POST /api/items/order`). Ready:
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
  is still ready, and fewer than `[items] max_running` (a tuning knob, default 3, 0 for no limit) items with the go are
  `in_progress`. A second pump at the same time finds the item `in_progress` and skips it, so one item never gets two
  tasks. The claim's `backlog-moved` event carries the reason `item claim` (`ITEM_CLAIM_REASON`), which tells it from
  headwork's other moves into `in_progress`.
- The start is `start_item` (the pump-free part of `backlog start`, also used by `backlog unblock`): a plain item spawns its
  task from its stored plan, linked to it. A claimed epic needs nothing more: its runner starts its children in the same
  pass.
- A task that started but whose link to the item was refused counts as started: `item-started` names it with
  `unlinked: true`, its queue lines go out as for any start, and the runner links the item to it again right away. When
  that link is refused too, the item stays `in_progress` with no task and the stale-claim reconcile links it later; it is
  never blocked `task_lost` while its task runs, so a Retry cannot spawn a duplicate.

The starts of one pass are also bounded by `many_sessions` minus the live sessions, as in the epic runner's pass
(0 for no limit); worker caps, gates and start holds apply as to any spawn. The pass stops once `max_running` items with
the go are `in_progress` instead of trying a claim for every remaining candidate. A store error on one candidate before
its claim is logged as `item-runner-error` and the pass goes on with the next.

### Failures and stale claims

A start that fails after its claim blocks the item `task_lost` with the error as its note (one line of at most 300
characters, `block_note_from_error`), so it shows in the "Needs you" digest and the dashboard's Retry respawns it. The go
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
`in_progress` and blocks, so a running item still counts toward `max_running` and a failed start keeps its approval for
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
analyzer for it as `backlog analyze` does, at any hour, and the analyzer's grill asks the user Go, Park or Drop. Nothing
past the analysis starts without the user's word: the go (section 17) is still the precondition for the work itself.

An idea (`Store::analysis_candidates`, in the backlog's order: `position`, then id) is an item that is

- top-level and owned by an agent (a `For you` item and an epic's child are never analyzed);
- in `backlog`, so not paused (Pause is the user's opt-out), blocked, or waiting on a dependency;
- past its `not_before`, with every dependency done, in a project headwork runs (another project's item is skipped
  silently, as in the item runner);
- never worked on: no `backlog-moved` event ever linked a task to it (an analyzer, a Start now, a spawn), and no analysis
  of it was ever logged (a move of kind `analysis`).

The last rule is what keeps an idea from being analyzed in a loop: a grill Park moves the item back to `backlog`, but its
analysis is logged, so the runner never takes it again. The same holds for an analyzer that ended without a pick, a
Start now and any task that ran. Only the user's own `backlog analyze` brings such an item back.

Caps, all of which apply at once:

- `[dispatch] max_analyzers` (default 1; 0 turns the runner off): the analyzers that hold a slot
  (`Store::analyzers_holding`): every live analyzer, whoever started it (the user's `backlog analyze` included), plus
  fresh claims no analyzer took yet;
- `[watch] many_sessions` minus the live sessions bounds the starts of one pass;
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
  for an item whose live task runs in the old project and for an epic that has an epic branch (the branch belongs to its
  project). An epic's children may be in other projects, so moving a child or an epic does not touch the rest.
- **Related items.** `backlog relate <id> --see-also <other>` (MCP `backlog_relate` with `to` and `relation` `see-also`) writes
  `See also #<other>` on `<id>` and `See also #<id>` on `<other>`; `--duplicate-of <other>` (`relation` `duplicate`) writes
  `Duplicate of #<other>` on `<id>` and `Duplicated by #<id>` on `<other>`. The links are note lines, so they show in the
  export and the item's notes and need no table; a line an item already holds is not added twice, and each changed item logs
  `backlog-edited`. A duplicate is not cancelled or merged by the link: cancel it with `backlog cancel`. The orchestrator only;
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

- `headwork backlog show <id> [--json]`: plain text that follows the dashboard's ticket panel, or the `ItemView` JSON; an
  unknown id is an error. The first line is `#id title` (the text when there is no title). Fields always prints; Description
  (only when the text says more than the title), Dependencies, Children, Tasks, Pull requests, Activity, Reports, Replaced
  outputs and Children's outputs print only when they have lines, so an empty section leaves no heading and no `none`.
  Activity merges asks (placed at the answer time), reviews (at the finish time), recaps and reports into one list, newest
  first; a recap and the first unused report of the same task within 600 seconds are one entry, as `entriesOf` in
  `dash/ticket.js` merges them (recap bodies are cut to 10 lines). Reports are the current outputs without the `decision` and
  `review_summary` kinds, each with a `view:` URL on `[dash] port` (the `/view` route for text, `/file` for a preview or
  render). The page ends with `panel: http://127.0.0.1:<port>/#item=<id>`.
- The MCP tool `item_show {id}`: read only, any item of any project, for the orchestrator and every worker; it returns the
  JSON with `outputs` trimmed (section 19, "Reading them"). `headwork backlog show --json` and the dashboard keep full bodies.
- The dashboard route `GET /api/items/<id>`: the same JSON, 404 for an unknown item; `/api/items/<id>/analysis` is unchanged.

### Outputs stored on a ticket

What agents produce for an item is stored on it in `item_outputs` (added to migration 0040, the epic's one migration):
`(id, item_id, task_id, kind, title, body, url, path, meta, created_by, created_at, superseded_by)`. The kind is one word of
`core::backlog::OutputKind`: `report`, `plan`, `decision`, `preview`, `render`, `note`, `pr_summary`, `review_summary` or
`link`; a new kind is a new word in code, never a migration. `meta` is a JSON object of free facts. Rows are immutable: a new
output of the same item and kind with the same `path` (or, without a path, the same title) replaces the current one, which
gets `superseded_by` and stays in the history. Each store logs `item-output-added`.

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
  item: a `plan` when the file name contains `plan`, else a `report` titled after the file. This is how the orchestrator's plan
  and audit files reach their ticket.
- `headwork backlog output backfill [--apply] [--json]` links, once, the notes files that item texts and notes name, and the
  `Writes:` files of the briefs of explorations linked to an item. It lists what it would store; `--apply` stores it. A file the
  item already holds as an output is left alone, so it can run again.
- `item_output_add {kind, title, body | path, url, meta}` stores any output. A worker stores on the item its own task works on
  (the single item linked to it now, else the single one `item_tasks` linked it to; with several it names one of them
  as `id`, and an item it never worked on is refused); the orchestrator names any `id`. An export that fails after the row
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
  and records, byte for byte, `size`, `sha256` and `media_type` (from the extension; absent for an extension the dashboard
  does not serve) in `meta`, next to any `meta` the caller gave. A missing path is refused. Re-adding the same path replaces
  the current row as for any output.
- A `Review` ask opened by a task that works on exactly one item attaches the file the session last sent with
  `SendUserFile` (within `file_window_secs`) as a `preview` output titled `Review preview`, made by the hook, and the
  stored question ends with `(preview: output #<id> on item #<item>)`. An item that already holds a current preview with the
  same `sha256` gets no second row, so asking again about an unchanged file adds nothing. A task with no or several items, a
  file that is gone and a failure (logged as a `review-preview` note on the task) attach nothing and never block the ask.
- The file can move or vanish (worktree cleaned): readers never fail on it. `item_show`, `item_output_list`,
  `backlog show --json` and `GET /api/items/<id>` set `missing: true` on a preview or render whose file is gone (`false` while
  it is there; absent for other kinds), and the text forms print `[missing]`. The stored row, its hash and its history stay.
- The dashboard serves a recorded file on `GET /api/items/<id>/outputs/<output id>/file` (`docs/dashboard.md`).
- The dashboard serves a text output's body, read only and as plain text, on `GET /api/items/<id>/outputs/<output id>/view`;
  only an output with a blank body whose kind carries text (not `link`) falls back to its file, inside the notes folders
  (`docs/dashboard.md`, sections 6 and 8).

Reading them: `item_output_list {id}` and `headwork backlog output list <id> [--json]` return the current outputs, the
replaced ones (both newest first) and, for an epic, its children's current outputs. `ItemView` carries the same value as
`outputs`, so `item_show`, `backlog show` (sections Reports, Replaced outputs and Children's outputs, each only when not empty; `backlog output list` prints `no outputs` when there are none) and
`GET /api/items/<id>` include them. `GET /api/items/<id>/analysis` serves the current `plan` output stored by the item's
analyzer with `source: "store"`, and reads that analyzer's plan file only when it stored none (`source: "file"`). Paths are
stored trimmed, with `~` expanded and forward slashes.

The agent-facing MCP reads disclose progressively: `item_show` shows each current output as its facts plus `body_chars` (the
body's size in characters) and an `excerpt` (its first 400 characters, cut at a character boundary), each replaced output as
facts and `body_chars` only, and an epic's children's outputs as id, kind, title and item id. `item_output_show {id}` returns one
output in full by its output id, for the orchestrator and every worker, as `item_show` is read. `item_output_add` answers with the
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
  actor: `user`, `hook`, `orchestrator`) and `answered_at`. Only `question` and `review` asks count; permission and tool asks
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
  call `item_show` (`hook::item_line`; no dump). The worker, explorer, lead, reviewer and orchestrator rules say to start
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
and the `allow_ask` list of the dashboard's item edit. `Store::set_item_allow_ask` refuses any actor but the user with
"allowed commands are set only by the user" and logs `item-allow-ask` (`item`, `commands`); no MCP tool takes the field, and
`backlog_add`, `backlog_edit`, `plan_add`, `plan_edit` and the `analysis_*` tools refuse a call that names `allow_ask` with
that message. Each command is checked when set with the spawn's own rule (`user_go::check_allow_ask`): one line, no
backtick, not blank, and it runs a configured user-only command. The commands show on the ticket (`allow_ask` in the
`ItemView` JSON, `allowed command:` lines in `backlog show`). A start of the item (`start_now`, `spawn_planned`, the epic
runner's child spawn, a respawn; never an analysis) passes them as the spawn's `--allow-ask`, so the task's first action is the `Allow`
ask; so does `spawn --backlog N` and the MCP `spawn` with `backlog`. They are added after the request's own commands,
without repeats, and only when the spawn's kind is main-only in the project; otherwise they are left out, the event
`item-allow-ask-skipped` is logged and the CLI or MCP result says so. An analyzer start takes none. Setting is refused
when the item's planned kind (default `code`) is not main-only in its project, and a later edit that changes the kind or
the project to one that is not main-only is refused while commands are stored, unless the edit clears them. The commands
are checked before anything is written; the edit and the commands are written in two steps, not all-or-nothing. The flag
table sees `allow_asks`, so the merge stays `ask`.

### Unread results

A done item whose result the user has not looked at is unread (migration 0050, `backlog_items.results_read_at`). A result is a
current `report`, `plan` or `decision` output stored by an `explore` task or by the orchestrator; code tasks' reports never
count. The item is unread while such an output is newer than its mark (never marked: any). Migration 0050 marks the items done
more than three days earlier read. A cancelled item never counts, and an epic stands for its own results plus its children's.
`headwork_core::backlog::unread_items` is the pure rule.

- `headwork read <id>` marks an item (an epic's children with it) read, `headwork read --all` every unread result,
  `headwork unread <id>` clears the mark. Workers refuse both; each logs `item-read` or `item-unread`.
- Answering counts as reading: when the user's answer to an ask (the dialog pick the hook records, `headwork answer`, or the
  orchestrator's `answer` tool passing it on) stores a `decision` output on the item its task works on, `Store::answer_ask`
  marks that item read in the same transaction (never its epic or children) and logs `item-read` with
  `{item, by: "ask", ask}`. The mark is the later of the answer time and the decision's `created_at`, so the user's own answer
  never leaves the item unread; a report stored afterwards does. The tick's settled answers (`headwork: ...`, actor `tick`)
  and permission or tool asks mark nothing. There is no setting: `headwork unread <id>` undoes it.
- The orchestrator's MCP tools `item_read` (`id`, or `all: true`) and `item_unread` (`id`) do for the user what `headwork read`
  and `headwork unread` do, as actor `orchestrator`, and reply with the items whose mark changed. Workers do not see them.
- `backlog show` and `item_show` carry `results_read_at` and `unread`; `backlog list --unread` lists the unread items whatever
  their status; the digest has a line `unread #<id> <title>: <kind> <age>` inside its ten-line cap; `headwork board` ends with
  `unread results: N`; `/api/kanban` has an `unread` list (item, kind, created_at, title, project).
- The dashboard shows it (`docs/dashboard.md`, section 7a): a blue dot on the Finished card and in the ticket header, an
  "Unread results (N)" strip, a header circle with N, and `POST /api/items/<id>/read` and `/unread` (section 8a). The ticket
  buttons `Mark read` and `Mark unread` call them, and so does opening a report, plan or decision output of an unread item
  (once, with a token). A GET never changes the mark.

## 20. Refinement: `backlog refine`

Backlog #319, epic #315 (`S:/Code/notes/ideas/315-backlog-refinement-task.md`). On 2026-11-30, 24 of the 50 open items needed
cleanup, and most of it could be found by reading the items. `headwork backlog refine [--json] [--apply]` lists them by kind.
The detector is pure (`core::backlog::refine`); `ops::refine` gathers the open items, the done items, the newest 30 merged pull
requests (title, body, commit messages, read through the git host; one the host cannot answer is skipped) and the project names.

| Kind | Found when | Proposed change | Safe |
|---|---|---|---|
| `delivered-unlinked` | a merged pull request names the item as `backlog #N`, or a done item's text, notes or done note says `ends`, `supersedes`, `replaces`, `delivers`, `closes` or `resolves #N`; no live task holds it | done, with the evidence as note | no |
| `superseded-by-text` | its text says `until #N`, `superseded by #N`, `replaced by #N`, `obsolete once #N`, or (with `interim`) names `#N`, and #N is done | cancel, superseded by #N | no |
| `date-in-text` | a `YYYY-MM-DD` in the text (standing alone: not inside a file name, and not after `before`, `by`, `until`, `due` or `deadline`), status `backlog`, no `not_before` and no `due` | set `not_before` to the first date | yes |
| `waits-in-text` | status `backlog`, owner `agent`, no live task, and the text says (whole words) `needs the user's`, `needs your`, `waits for|on the user`, `waiting for|on`, `waits for|on`, `when ... exists`, or `late|early|mid <month>` | block `decision` when it waits on the user's goal, budget, choice or approval, else `event`, with the clause as note | yes |
| `dep-done-with-condition` | status `backlog`, every dependency done, and the text adds `only if`, `only when` or `unless` | block `event` with the condition | no |
| `stale-age` | status `backlog`, `added` more than `stale_days` (14) ago, no task, notes, dates, parent or dependency | ask: date, cancel or keep | no |
| `shared-source-group` | three or more open items with no epic cite the same `Source:` note | group under one epic (one finding, on the lowest id) | no |
| `project-mismatch` | the text names exactly one other project and never its own | move to that project | no |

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
`refine = true`, the default; `stale_days`, default 14). `--json` is for the grooming skill (its step 0 is backlog #320), which puts the
proposals into its one batched ask.

### Judgement: grooming step 0 and the weekly explorer

The unsafe kinds need judgement. A plain `backlog refine` (not `--apply`) logs `backlog-refine-reviewed`; that event is the
record of a refinement, whoever read it. Two readers run it:

- **Grooming step 0** (`plugin/skills/grooming/SKILL.md`) reads `backlog refine --json` first, checks each proposal against the
  code, and batches the proposals, oldest first, into the one ask of grooming with its other decisions (at most four
  questions). The answers are applied with `backlog done`, `cancel`, `edit --parent`, `edit --project`, `relate` and `edit`.
- **The weekly explorer** runs the fixed brief `plugin/skills/grooming/refine-explorer-brief.md`: the same read, each finding
  checked against the code and merged pull requests of every project read only, the proposals with evidence written to the
  explorer's notes path, and one batched ask. It also runs a judgement pass over the whole open backlog, report only: duplicates
  (`cancel as duplicate of #N`), items that are one piece of work (`merge into #N`), clusters that should become an epic
  (`new epic <name>`) and items that belong in an existing epic (`move into epic #N`), each a separate proposal grouped by
  project. The orchestrator applies only what the user approves, with `backlog edit --parent`, `cancel` and `add --epic`.

When no refinement read was logged for `refine_days` days (default 7) and open items exist, the digest shows
`backlog refine due` (section 8, line 9), and the orchestrator spawns the explorer.

## 21. The groom ticket

Decision: `docs/decisions/2026-12-07-grooming-split.md`. Epic #223, child C7. Grooming no longer needs the orchestrator:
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
`plan_add` and `plan_edit`; `backlog edit --migration on|off --scene ID` and the dashboard's JSON routes (`POST /api/items` and
`/api/items/<id>/edit`) set them too; the dashboard has no form field for them. A scene has one rule in core (`check_scene`, `parse_scene`)
for every input path (CLI, dashboard, MCP; the store only trims): trimmed, at most 100 characters, no control characters;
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
  same project when both plan a migration, unless both are children of one epic that runs on an integration branch (that
  epic keeps its one migration on the branch), or when both name the same scene (compared trimmed). A lead and its parts
  never hold each other (a deliberate exception to the one-agent-per-scene rule: the lead hands its scene to its part and
  coordinates instead of editing it); two parts of one lead on one scene do.
- The guard is `Store::start_task`: it refuses as `Refusal::Held` (`start-held: held: task X holds ...`), so every start
  path is covered (the queue, the item and epic runners, a CLI spawn, the dashboard). A held task stays `queued` and
  starts in the first pump after its holder closes. The `refused` event is logged once while the same hold repeats.
- The item and epic runners check an item's plan before they claim it. A held item takes no item or stage slot and the
  runner moves on; `item-held` (`item`, `holder`, `hold`) is logged once per item and holder.
- Subagents are not seen by headwork; the rules keep covering them in prose (`docs/decisions/2026-12-07-start-holds.md`).
