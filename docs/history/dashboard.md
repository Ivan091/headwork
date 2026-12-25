> **History.** Describes the web dashboard, removed on 2026-12-12. Current docs: `docs/overview.md`.

> **Retired.** The web dashboard was removed on 2026-12-12 (`docs/decisions/2026-12-12-dashboard-removed.md`). This document is kept as history; the console tools and the `headwork backlog` commands replace what it describes (`headwork graph` was deleted on 2026-12-25).

# Dashboard: a live graph of the agents working together

Status: plan of 2026-11-22; D1 built 2026-11-23 (`headwork graph`), D2 built 2026-11-23 (`headwork dash`), D3 built
2026-11-23 (live stream and replay slider), D4 built 2026-11-23 (cost and health; trial in
`docs/trials/f-dashboard/results.md`); see `docs/history/decisions.md`. The user's request: "a
dashboard for headwork, web-based, which should illustrate a map of agents working together, something like an
Obsidian map or rather a graph of agents, like in Neo4j, so I can see and check how agents are working together." The
user's answers are in section 11 and are worked into the sections above.

## 1. What to answer

- Who is working right now, on what, under whom: each task's lead, its parts, their subagents and
  helpers.
- Who talks to whom: spawns, session messages, reports, asks to the user and their answers.
- Where a task is stuck: a session waiting on the user, a review with open findings, a job that runs on, a pull request
  waiting for its gate.
- How a task unfolded: replay the event log and watch the graph grow, talk and shrink.
- What each agent cost (tokens from `usage`, docs/usage.md), drawn as node size or shown on click.

## 2. Shape: `headwork dash`, a page served by the binary

`headwork dash [--port 8740] [--open]` serves one page on `127.0.0.1` only. Every `GET` reads `state.db` through a second
connection with `query_only`; the only writes are the `POST` routes of sections 8a and 8c, each behind the dashboard's token. No Node, no build step, no extra service; the page
ships inside the binary.

Open by default: the tick (stage `dash`, event `dash-started`) starts the dashboard (`ops::dash::DashStarter`). With `enabled`
(default on) and nothing listening on `port` (8740) it starts a detached `headwork dash`. The tick passes no `--open`, so it
never opens a browser (`docs/decisions/2026-12-08-orchestrator-off.md`); a server already running is left alone. To see the
page, run `headwork dash --open`: while one runs it opens its page with the token it saved, in whose fragment the token
travels (section 8a). The orchestrator that once started it on launch was removed on 2026-12-08.

- **Server:** `tiny_http` (synchronous, no async runtime, small) on a thread pool of std threads, in a new module
  `ops/dash/`. JSON endpoints plus the static page. The graph building is pure, in `core/src/graph.rs` (facts in, nodes
  and edges out), so it is table-tested like the rest of `core`.
- **Page:** plain HTML and JavaScript, no framework, embedded with `include_str!`. The graph is drawn by
  **Cytoscape.js** (MIT) with the `fcose` force layout and compound nodes, vendored as files in `dash/` (pinned
  versions, checksums in `dash/VENDOR.md`), never loaded from a CDN, so it works offline.
- **Why Cytoscape.js:** force and hierarchical layouts, styling by
  data, tens of thousands of elements, and an Obsidian/Neo4j-like feel with pan, zoom, drag and focus on a neighbourhood.
  Weighed: vis-network, sigma.js (fast but weak on labels), D3 (everything by hand),
  a real Neo4j (a database to run and keep in step; kept as a later export, section 10).
- **Lifecycle:** run by hand, or as a registered job (`job_start`) so park and resume carry it. `headwork doctor` gains no
  check: the dashboard is optional.

## 3. Nodes

Every node has an id, a kind, a label, a state (drawn as colour), a start and an end time (for the replay) and a details
panel on click.

| Kind | From | Label | Notes |
|---|---|---|---|
| `user` | one fixed node | you | asks point at it; drawn apart, at the top |
| `lead` / `worker` | `tasks`: a lead task, or a plain task | `<project>-<slug>` | one node per task, holding its newest session; coloured by the task's state (`queued`, `working`, `in_review`, `merged`, ...); every session it went through (park, resume, restart) is listed in the details panel (`session`, `earlier_sessions`); lead is drawn larger |
| `part` | `tasks`: a task with a lead | `<project>-<slug>` | the same one node, hanging off its lead by a `part-of` line, not nested |
| `subagent` | the `agents` table (section 5) | agent type | hangs off its caller by a `called` line; description, model and depth in details; `seen`, `running` or `done` now by its meta file's `finished`, `running`/`done` at a past instant; the live view keeps only those still running; D2 collapses them into a count badge |
| `helper` | `helper-session` events | `headwork:helper` | hangs off its task by an `opened` line |
| `review` | `reviews` | flow and level | the reviewer lead part gets a review badge |
| `review-node` | `review_nodes` | node name (correctness, tests, ...) | under the reviewer part; findings count and verdicts in details |
| `job` | `jobs` | label | satellite of its task; colour by state |
| `pr` | `prs` | `#<number>` | satellite of its task; gate and merge state |
| `ask` | `asks` open or answered | header, else the start of its question | edge-node between the session and `user` while open; folds into a line on the edge once answered |
| `item` / `epic` | `backlog_items` (section 4a) | `#<id> <start of its text>` | the item's status (`backlog`, `in_progress`, `blocked`, `done`, `cancelled`) is its state; the project and full text are in details; an epic is drawn larger |
| `external` | a message address headwork does not know | the address | drawn apart, its id a hash of the address; a name headwork knows but this view does not draw gets no edge |

Projects are not nodes: tasks are coloured or grouped by project (a filter, section 7).

## 4. Edges

| Edge | From | Meaning |
|---|---|---|
| `spawned` | user → task (`task-created` event, actor) | who made a top-level task (a part has `part-of`) |
| `part-of` | part's task → lead's task (`tasks.parent_id`) | a dotted line; nothing is nested |
| `depends-on` | task → task (`tasks.depends_on`), part → part (`after`) | dashed |
| `called` | task → subagent, or parent subagent → nested one (`agents.parent_agent_id`) | thin |
| `opened` | task → helper, task → job | thin |
| `message` | task → task, external or subagent (`SendMessage`) | counted from the receiver's `prompt` event when it is a session headwork runs, labelled with the sender's last summary; else from the sender's event; animated pulse when it happens |
| `asked` | task → ask → user while open, task → user once answered or superseded | red while open; weight is the ask count |
| `reviews` | review → the task under review | the review loop; findings per node come in D4 |
| `ran` | review → review-node (`review_nodes`) | the flow's nodes as they run |
| `delivered` | task → pr | |

**The one data gap: who a message went to.** The `PostToolUse` hook logged `tool-used` with only the tool name, and
the receiver's `prompt` event has `from` but no recipient for messages to something that is not a session headwork
runs. Change: the `tool-used` event for `SendMessage` also stores `to` (the address in the tool input `PostToolUse`
receives) and the sender's `summary`, each trimmed, stripped of control, bidirectional and zero-width characters and
cut to 120 characters, never the body. The receiver side already logs `cross_session` and `from` on `prompt`, also for
senders outside headwork and for history before `to`; a message to a session headwork runs is counted there, and one
to anything else from the sender's event. A message to a name headwork does not know becomes an edge to an `external`
node. No schema change, an event payload field only.

## 4a. Backlog items

Items are nodes `item:<id>` (`kind` `item` or `epic`), read straight from `backlog_items` and `backlog_deps` by `Store::graph_facts`. A view draws an item when:

- it is linked to a task the view draws (any status); or
- it is open (`backlog`, `in_progress`, `blocked`) and has a dependency or a dependant; or
- it is an epic with an open child (the last two rules apply to every view except one task's, `--task`).

Edges: `depends` (item to the item it waits for, dashed amber), `part-of` (item to its epic, dotted) and `tracks` (task to its linked item, dotted); an edge whose other end is not drawn is left out. A past instant (`--at`, the replay slider) draws the items and the dependencies added by then (`created_at`); a replay draws only the dependencies still stored, so a dependency removed before now is not drawn even at an instant when it existed, and an item's status is not replayed from the `backlog-moved` events, so each shows the status it has now. The page has a `backlog items` filter and a legend entry; the project filter applies through the item's project.

## 5. Store: one new migration

Everything else is already in the store. One table, at the next free migration number:

```sql
CREATE TABLE agents (
    agent_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    agent_type TEXT,
    description TEXT,
    model TEXT,
    spawn_depth INTEGER,
    parent_agent_id TEXT,
    first_at TEXT,
    last_at TEXT
);
CREATE INDEX agents_session ON agents(session_id);
```

Filled by the same reader that fills `usage` (`ops/usage.rs`), in the same transaction as the usage rows: when it reads
new lines of a subagent transcript it also reads its `agent-<id>.meta.json` (description, type, model, depth) and
widens `first_at` and `last_at` to the lines it read. The migration seeds the table from the `usage` rows already
stored (type and times); `headwork usage --backfill` rereads every transcript and adds the descriptions. The task is
not stored: it is the calling session's, so it follows a session the store learns later. Descriptions are the
short labels the caller gave the `Agent` call, never prompts or output. A nested subagent's meta names its parent
(`parentAgentId`, kept in `parent_agent_id`), and it hangs off that agent; `spawn_depth` is shown in the details.

## 6. Endpoints

All `GET`, JSON (except the page, its scripts, an output's file and an output's text), read only (the writes are in sections 8a and 8c):

| Path | Returns |
|---|---|
| `/` | the page |
| `/api/graph?at=<time>&scope=<live\|all\|task:<name>>` | nodes and edges as Cytoscape elements, the state at that time (default now); the scope takes a task name like `headwork graph --task` |
| `/api/events?since=<event id>` | new events since an id, each mapped to a graph change (node added, state changed, edge pulse) |
| `/api/node/<id>` | details for the side panel: state history, last report, recap, tokens by type, prs, asks, findings; for a task also `items`, the backlog items it works on as `[id, status]`, shown as `#id · status` |
| `/api/range` | first and last event times, for the slider |
| `/api/stream` | server-sent events: the same changes as `/api/events`, pushed as they land |
| `/api/gates` | the cpu and gpu slots, holders and waiters, read from the slot folders |
| `/api/machine` | the Machine panel (section 8c): `mode` (`normal`, `parking`, `parked`, `resuming`); `park_running`: a park process holds `park.lock` or one was started in the last 30 s (`park.starting`), so the page disables Park; `park`, the newest park (`id`, `started_at`, `deadline`, `stalled`: parking with no live process holding `park.lock` and no park started in the last 30 s (`park.starting`), so Park carries it on, `finished_at`, `resumed_at`, `summary`: its resume summary file, `summary_text`: that file's text, cut at 256 KiB with `summary_truncated`, read only when the store's path names a `.md` file directly in the home's `recaps` folder); `asks`, the asks the tick raised that wait on an answer, oldest first, each `{id, task, task_id, topic, question, options}`; `console`, the live consoles, newest first, each `{session, title, project, age_s, surface}` (`project`: the project whose main checkout it runs in, or null); `projects`, the enabled project names for the New console pick (`ops/dash_machine.rs`); `dispatch`, the dispatch pause `{paused, line, waiting: {queued, go_marked}}` (`line` is the text the banner shows, null while running); no parameters, `GET` only |
| `/api/backlog?status=&project=&owner=` | the backlog items (status `open` by default: backlog, in progress and blocked; or one status, or `all`; the old `state` with `dropped` for cancelled is read for one release), each with `status`, `blocked_reason`, `blocked_note` and `status_before_block`, `waiting`: the ids of the open items that wait on the user by the "Needs you" digest's own rule (`core::digest::waiting_items`), and `today`; `analyzed`: the ids of the `backlog` items with an analysis logged (`Store::analysis_logged`), and `startable`: the ids of the `backlog` items a start accepts (`Store::item_analyzed`: analyzed, an epic's child or the user's own); and `epics`: every epic's `id`, `name`, `color` and `done`, ranked among all epics as `/api/kanban` ranks them (the Backlog tab colours epic rows by it); the Backlog tab polls it every 30 s while open |
| `/api/items/<id>/outputs/<output id>/file` | the file a `preview` or `render` output of that item points at, with its media type (`image/png`, `image/jpeg`, `image/gif`, `image/webp`, `video/mp4`, `video/webm`, `video/quicktime`); only an output the store records for that item and only of those two kinds, never a path from the request; 404 for no such output, `{"error":"missing","missing":true}` with 404 when the file is gone, 415 for an extension that is not an image or video, 413 above 256 MiB; `GET` only |
| `/api/items/<id>/outputs/<output id>/view` | the text of an output of that item (every kind but `preview` and `render`), read only, as `text/plain; charset=utf-8`: its stored body; only when the body is blank and the kind carries text read from a file (not `link`), the file its stored path names. A file is read, for the fallback or to compare it, only when the path is absolute, has no `..` and no UNC or device prefix, ends in `.md` or `.txt` and lies lexically inside a `[hooks] brief_writable` root (`outputs::within_roots`, the exports' own rule) before anything touches the disk, then is a regular file and no symlink, canonicalizes (links and junctions resolved) strictly inside a canonicalized root, and is at most 512 KiB of UTF-8. `X-Headwork-Source` is `store` or `disk`; `X-Headwork-Disk` says how the named file compares with this output's text by SHA-256 (CRLF read as LF): `none` (no path), `same`, `changed` (edited since, or rewritten by a newer output), `missing`, `unreadable` (locked, denied or another I/O error), `unknown` (the config did not load), `not-served` (a file the checks refuse). Never a path from the request; 404 for no such text output on that item (another item's, a preview or render) or one with no text to show, `{"error":"missing","missing":true}` with 404 when the file is not found, 403 for a file a check refuses, 413 above 512 KiB, 415 for a file that is not UTF-8, 500 for an unreadable file (with the I/O error) or a config that did not load; `GET` only (`ops/output_view.rs`) |
| `/api/items/<id>` | the item's ticket (`Store::item_view`, `ItemView`): fields (with the short `title` and the day it was `added`), links, tasks, pull requests, reviews, asks, recaps and outputs (a file output whose file is gone is marked `missing`); each review's `decided` findings carry `reopen`, `{"to": ...}` for the move a reopen would make or `{"refused": ...}` for its refusal (filled by `review_reopen::annotate`); 404 for no such item; `GET` only |
| `/api/items/<id>/analysis` | what the Review panel shows for an item (section 7b): the item, its children with their plan rows, why it is blocked, its analyzer and the plan's text (the analyzer's stored `plan` output first, else its plan file; `plan.source` says which); 404 for no such item; `GET` only |
| `/api/kanban?project=&recent_days=<n>` | the kanban board (section 7a): six columns (`analyze`, `todo`, `in_progress`, `needs_you`, `on_hold`, `paused`; done and cancelled items and ideas with no go outside the analysis queue's head are no cards), each with its `key`, `count`, `limit` (the column's WIP limit, `null` when none), `over` (whether `count` is above it) and `cards`, those that need the user first; a card is the item as `/api/backlog` serialises it plus its `lane` (epic grouping), `project_lane`, `waiting`, `held`, `drift`, `analyzer`, `analysis_next`, `analysis_ready`, `analyzed`, `planned`, `stage_label` and `task` (id, state, status, model, effort, review, open pull requests, parts, tokens, estimate, findings, `waiting_for`, `silent`); also `epics` (every epic with its `color`), `lanes` (one per project, and one per epic: `epic` holds the epic item, its children's `counts` by status, done and cancelled included, and their summed `tokens`; an epic is a lane, not a card, and a card's `lane` is `epic:<id>` while its epic exists), a card's `deps` (`id` and `status` of each item it waits on), `waiting` (the digest's ids), `unlinked` (live tasks no item links, without the tasks an item blocked `task_lost` already shows as lost: `Marks::lost_tasks`, from `Store::items_lost_since(0)`), `today`, and `recent`: the items finished within `recent_days` (default 2, 1 to 30, today counting as the first), newest first, at most 12, each `{item, finished}`, with `recent_total` counting all of them and `recent_error` set when the store could not read them, and `morning_error` likewise for the morning marks; `GET` only, no store write, no replay |
| `/api/history?project=&epic=&outcome=&from=&to=&q=&after=&limit=` | the finished items, `done` and `cancelled`, newest finish first (section 7c): `{items, next, total}`, each item `{item, finished, children}` with `item` as `/api/backlog` serialises it; `outcome` is `done`, `cancelled` or `all`; `epic` keeps the children of that epic; `from` and `to` are `YYYY-MM-DD`; `q` is a case-insensitive text found in `#id`, text, done note or task name; `after` is the `next` of the page before; `limit` is 1 to 200 (default 50); `total` counts every match whatever the page; `GET` only, read only |
| `/api/snapshot.md` | the board and the backlog as one Markdown file (`docs/internals.md`, "The snapshot"), answered `text/markdown; charset=utf-8` with `Content-Disposition: attachment; filename="headwork-snapshot-<stamp>.md"`; the header's "snapshot" link downloads it, so the server writes nothing and no token is needed; no parameters; `GET` only, read only |

**Live:** the page opens `/api/stream`; the server polls the `events` table every second for ids above the last one it
sent (cheap: the primary key) and pushes the mapped changes. A dropped stream falls back to polling `/api/events`.

**Replay:** `/api/graph?at=T` builds the graph from rows whose start is at or before `T` (tasks
while they exist then) and their states from the logs: task `transition`, `pr-state`, `job-state`, `job-started`,
`job-forgotten` and `review-<trigger>` events, and review nodes' start and finish times (`core/src/graph`,
`change_at`). The slider asks for
snapshots while dragged and plays forward from a point by applying `/api/events` in order at 1x, 10x or 100x, so
messages pulse and nodes appear in the order they happened.

## 7. The page

- **Canvas:** the graph, force layout (the user node starts pinned top and in the middle, but the crossing reducer below may move them); each task one node, its parts joined
  to it by lines. Toggle a hierarchical layout (tasks → parts → subagents).
- **Colour by state:** working green (a working task also has a ring moving outward, still under `prefers-reduced-motion`), needs_user red, in_review amber, queued grey, closed faded (hidden by default
  in live view). The header checkbox "hide done" hides every faded node (closed or merged tasks, done jobs and subagents,
  merged or closed pull requests, finished reviews, answered asks); it is on at first load, and a choice stored in
  localStorage wins. Node size by tokens (log scale) when "size by cost" is on.
- **Side panel on click:** the node's details from `/api/node/<id>`; a "focus" button keeps only its neighbourhood (two
  hops), like Neo4j Browser's expand.
- **Filters:** project, task state, kinds (hide subagents, jobs, prs), time window, "only live".
- **Slider:** bottom bar from the first event to now, play and speed buttons, "live" snaps back to now.
- **Badges:** `silent` on a task that closes without asking (drawn as "· silent" after its state); open asks to the user counted on the user node; tick findings (`findings`) as warning badges on the node
  they name.
- **Search:** type a task or session name to jump to it.
- Light and dark theme from the system setting. No external requests.
  After each force layout (not the hierarchy one), `dash/untangle.js` treats edges as straight lines and moves nodes: a node swaps
  places with another of its own connected component, or moves beside a neighbour, only while that lowers the crossings of its
  edges. It stops after 15 rounds or 150 ms, and does nothing above 120 nodes or on a bad position. A failure keeps the force
  result. Relayouts animate from the old positions. `node dash/untangle.test.js` tests it.

## 7a. The board

`graph | board | history` buttons at the left of the header switch the page between the graph, the kanban board and the History tab (`#board` in
the URL, remembered in localStorage). The board reads the store only; its buttons (section 7b) write through the token-guarded routes of section 8a. Item editing (fields, dependencies, block, go, order) is in the Backlog tab, section 7d. Its code is `core/src/kanban.rs`
(pure: items, tasks and the waiting ids in, columns out), `ops/kanban.rs` (the facts from the read-only store and the
status lines of `ops/status.rs`) and the page files `dash/kanban.js` and `dash/kanban.css`; `app.js` only dispatches a
`dash-change` event on each stream `change` and exposes `dashSelect`.

- **Columns** are six, in this order (`key`): Analyze (`analyze`), To Do (`todo`), In progress (`in_progress`), Needs you (`needs_you`), On hold (`on_hold`), Paused (`paused`). Each column object carries `limit` (its WIP limit from `headwork limit`, `null` when none) and `over` (more cards than the limit); the limits cover the whole board, so `over` ignores the project filter (`docs/decisions/2026-12-10-column-wip-limits.md`). There is no Backlog column (the ideas with no go are in the Backlog tab, section 7d, unless they head the analysis queue; an idea with no go waiting on a dependency stays there too, and On hold holds the ones with a go and the in-progress ones). There is no Done / cancelled column: an item that finishes leaves
  the columns at once. Above the board a collapsed "Finished in the
  last 2 days (N)" strip lists those items as small cards (a blue edge and a `✓ done` badge, or a violet edge, a
  struck-through title and a `✕ cancelled` badge, so the two never rest on colour alone; at most 12, newest first) with a
  link "all in History". In an epic lane the done and cancelled children are no cards either: the lane header counts them
  and links to the History tab filtered by the epic. Held items (a future `not_before`) are dimmed and sorted last.
  `core::kanban::stage_of` puts a card in its column from its stored status, its go (`go_at`) and its task's status
  (`docs/decisions/2026-12-05-board-five-columns.md`, which replaces the eight columns of `2026-12-01-board-stages-columns.md`).
  A planned card that waits shows `waits for #12 (in progress)`, or `waits for 3 (1 working, 2 idea)` for several, built from each dependency's `DepLabel` (`label`, `action`, `skip`); its tooltip has one line per dependency with its title. There is no card button: starting dependencies is the ticket's (section 7e).
  An open item with no go is an idea: `stage_of` gives it the internal stage `backlog`, which `build` filters out, so it is no card and opens no lane:
  - **Analyze**: an item under its analyzer (`Store::is_analyzer`; chip `analyzing`) and the head of the analysis runner's queue
    (chip `next`): the first `[dispatch] max_analyzers` (at least 1) of `Store::analysis_candidates` in a project headwork runs
    (`ops::analysis_runner::queue_head`, passed in as `Options::analysis_queue` so `core::kanban` stays pure;
    `docs/backlog.md`, sections 10 and 17a). The analyzing cards come first.
  - **To Do**: the open items with a go (`go_at`: chip `go`; `docs/backlog.md`, section 10, "The go and the board's columns") and
    the children of an epic that is started or has a go and have not begun (`planned`: `backlog` or blocked `depends`). The chip says what the card
    waits for: `go`, `planned` or `waits for #12`.
  - **In progress**: a task that merged and is closing (chip `merged, closing`), a task whose pull request is open (`PR open`),
    a task that works (`working`, spawning; parts included), a queued task (chip `queued, waits for a slot`,
    `waits for slot cpu` or `waits for dependency <task>`), in that order.
  - **Needs you**: only what the user can act on from the page, the digest's blocked-for-user list
    (`BlockReason::waits_on_user`): `decision` (a card whose newest block event is of kind `analysis`,
    `Store::analysis_blocked`, has `analysis_ready`; answered in the ticket panel, whose header says it), `task_lost` and
    `partial` (buttons Retry and Re-analyze) and `dep_cancelled` (buttons `Drop dependency`, `POST
    /api/items/<id>/drop-cancelled-deps`, and `Cancel`; section 8a).
  - **On hold**: what waits on something else: blocked `event` and `depends`, a parked or interrupted task (chip `parked`)
    and no live task (`no task`, drift).
  - **Paused**: the items blocked `paused` (the user put them off on purpose) or `dep_paused` (a dependency is paused). A
    paused card is calm, not a warning: it shows the user's note (`blocked_note`), a chip `paused since <date>`, and
    `N waiting on it` when open items depend on it (`pause`: `since`, `dependents`, `waits_on`); a `dep_paused` card shows
    `waits on paused #N` instead. A `paused` card has a `Resume` button (the `unblock` verb, also in the ticket panel); a
    `dep_paused` card has none, it resumes by itself when its dependency does.
  - **Order in a column**: cards that need the user first, then the furthest sub-stage first (merged and closing above PR open above working above queued;
    analyzing above next in Analyze; planned above go in To Do; stalled tasks above blocked), held items last.
- **A task that asks the user is a badge, not a column.** A task or part with an open ask stays in the column of its real stage
  (`core::kanban::stage_status` ignores the ask); the card gets a red `needs you` chip and edge (`core::kanban::needs_you`).
  The Needs you column holds the blocked items; the strip that used to repeat them above the board is gone. Read side only: no route
  answers the ask (a dialog ask cannot be answered from outside).
- **Lanes** are projects by default: a card sits in its project's lane (`project_lane`). The toolbar switch "group by epic" (off by default, kept in the page only) swaps them for the epic lanes: an epic's lane (`lane`, `epic:<id>`) holds its children (whatever their project) in the column of their own status, under a header with the epic's status, its children's count per status and the tokens their tasks spent. An epic is no card. The header's project filter narrows the board to one project, keeping the epic lane of a child it shows. The dependencies of a card are in its ticket panel. The search box filters cards by id, text or task name. The graph's task panel lists the item (`#id · status`) the task works on.
- **Epic colours**: `epics` lists every epic with a `color` (0 to 11): its rank by id among all epics, round a twelve-colour palette (`--epic-N` in `kanban.css`, a lighter set in dark mode, apart from the done blue, the cancelled violet and the status colours), so a colour never changes while no earlier epic appears (`docs/decisions/2026-11-28-kanban-epic-colors.md`). Each child card carries a chip `#id name` with a coloured dot (tooltip: the epic) and a coloured top edge; the epic's lane header takes the same colour; cards with no epic have none. A legend of the chips sits in the toolbar. A done epic is hidden: no epic lane under "group by epic" and no legend chip, until the toolbar checkbox "show done epics" (shown only when a done epic exists, kept in the page only) brings them back; each `epics` entry carries `done` for this. An open epic with no card on the board (the epic itself or one of its
items, read from the card's `lane`), such as one still all in the Backlog tab, gets no legend chip and no lane either.
Colour is never the only cue: the chip names the epic.
- **Cap**: each column shows at most 10 cards (`DEFAULT_CAP`), whatever the lanes or the grouping: the cards waiting on you first, held last, then newest id first. The header stays one line (`To Do 25 · 15 hidden`, the full text in its tooltip) and a row under it offers `show 10 more`, `show all` and, once raised, `show 10`. The choice is per column, kept in the page and gone on reload.
- **Cards** show seven fields and at most two badges, the rest is in the ticket panel (section 7e): the key (project and
  id), the type (`epic`, or the task kind), the title (the item's `title`, else its text clipped to 70 characters), the
  assignee (the live task's name and model, or `you` when the user owns the item), one date (`due`, else `not before`), one
  warning badge and one `needs you` badge. The warning is the worst of: the block reason in words (`its task was lost`,
  `waits for a dependency`, ...; never the stored code), a dead dependency, failing checks, a conflicting pull request,
  `no live task`; its tooltip is the same text. The `needs you` tooltip says that the item or its task waits. A finished card also shows `✓ done` or `✕ cancelled`. The epic stays a coloured left edge (tooltip: the
  epic). Dropped from the card: the owner chip, the added date, dependencies, the stage label, the analyzed and
  analysis-ready chips, the task and graph chips, model and effort, review, pull requests, parts, tokens, findings,
  `waiting for`, `silent`, and the notes block. A click opens the ticket panel.
  Live tasks no item links are listed under "No item", still with their task chips; the page shows them collapsed as
  "Tasks without an item (N)", and leaves out a task whose item is blocked `task_lost`, since that card says it. A planned
  card that waits on a dependency shows one chip, `waits for #N`, not a second warning.
- **Live:** the board reloads `/api/kanban` on the stream's `change` line, at most once a second, and only while shown.

Zoom check (manual; the kanban script tests have no layout engine): open the board with `headwork dash --open`, then at
125, 150, 200 and 300 percent browser zoom and at a viewport under 600 px wide confirm that no card overlaps another or
spills out of its column. Cards in a column take the column's width (`.kb-col .kb-card { width: auto }`). The
board scrolls sideways when the six columns no longer fit.

- **Unread results** (`docs/backlog.md`, "Unread results"): `/api/kanban` carries `unread: [{item, kind, created_at, title, project}]`
  (`core::kanban::UnreadEntry`, the title and project filled by `ops/kanban.rs`; `core::backlog::unread_items` stays pure). The page
  shows a blue `● unread` chip on a Finished card whose item is listed, an "Unread results (N)" strip above the Finished strip
  (a `details`, shown only when N > 0 and whatever the age of the items; each row is the project and id, the title, the kind
  and the age, and a click opens the ticket; with a token its first line is a `Mark all read (N)` button, N the full unread count
  whatever the search filter shows: it asks `window.confirm("Mark N results read?")`, is disabled while its post runs, posts
  `/api/items/read-all` and reloads the board, so the strip goes at 0), and a blue circle with N in the header (`#unread-circle`, hidden at 0, kept
  current in every view) whose click opens the board with the strip expanded. A GET never marks anything read: only the
  POST routes of section 8a do (the two per-item ones and `read-all`).

With a ticket open, the board outlines its dependencies: the open card is ringed, its upstream cards (what it waits on) are marked ↑ blue, its downstream cards (what waits on it) ↓ amber, every other card is dimmed, and a strip above the columns counts them. The outline is page state, not in the URL: a click on the board outside any card, strip, button or toolbar control hides it (the press and the click must both land there, so a text selection or divider drag that ends on the board does not count) and the panel stays open; a press inside the panel, opening a ticket (card click, Enter, `#item=`) brings it back, and closing the ticket (`Esc`, `✕`) removes it at once through the `dash-ticket` document event.

## 7b. The analysis block and the board's buttons

The Review panel moved into the ticket panel (section 7e): a card in Needs you no longer opens a panel of its own; its click opens
the ticket, whose Description tab shows the analysis block. The block reads `GET /api/items/<id>/analysis`
(`ops/dash_analysis.rs`): the plan's Verdict, Estimate and Summary, the single-task brief of a plain item, the children in order with
their kind, model, review level and dependencies, the grill's Answers (read only, `docs/backlog.md`, section 15), the
Questions (one answer box each) and the plan file as Markdown. The answer
holds `item`, `review` (`analysis`, `decision` or `none`), `brief`, `children` (`item`, `task_kind`, `model`, `review`),
`analyzer` (`id`, `name`, `state`) and `plan` (`file`, `text`, `truncated`, `source`, `output`, `summary`, `verdict`,
`estimate`, `questions`, `answers`: the `## Answers` lines without their numbers and the `Pick:` line; null when there is
no plan) and `files`: the item's current previews and renders, each `{output, kind,
title, path, media_type, missing}`, drawn in the panel as a thumbnail (image), a video player or a `missing: <path>` line, from
`/api/items/<id>/outputs/<output id>/file`. The plan is the current `plan` output the analyzer stored on the item
at `analysis_finish` (`source: "store"`, `output` its id, `file` the path it was written to); when that analyzer stored
none, the file is read instead (`source: "file"`, `output` null): the last path on the `Writes:` line of the analyzer's own
stored brief. The analyzer is the task of the newest `analyze` move (`Store::analyzer_task`), so a re-analysis shows its
own plan, never an older analyzer's row or another task's report; no path comes from the request. The text is cut at
256 KiB either way. The route is `GET` only, with the read-only store, like every other read.

The buttons appear only when the page holds a write token (`headworkCanWrite()`, `dash/token.js`), and post through
`headworkWrite` with the token header (section 8a); a refusal (409) or failure shows its text in the panel (on the card for a
card button), a success reloads the board and the panel.

| Where | Button | Route | Confirm |
|---|---|---|---|
| Ticket header, `analysis ready` | Start | `POST /api/items/<id>/start` | yes: the children, verdict and estimate |
| Ticket header, a child its epic's runner skipped (`stalled`) | Start | `POST /api/items/<id>/start` | yes: names the reason |
| Ticket header, `analysis ready` | Later | `POST /api/items/<id>/later` | no |
| Analysis block | Re-analyze | `POST /api/items/<id>/reanalyze` with the note and the non-empty answers | no |
| Ticket header, another decision | Unblock | `POST /api/items/<id>/unblock` | no |
| Ticket header, a done or cancelled item | Reopen | `POST /api/items/<id>/reopen` | no |
| Card and ticket header, blocked `task_lost`, `partial` | Retry (the card also Re-analyze) | `retry`, `reanalyze` | no |
| Card and ticket header, blocked `event` | Unblock | `POST /api/items/<id>/unblock` | no |
| Ticket Activity, a decided finding | Have it fixed, Drop it | `POST /api/findings/<id>/reopen` | no |
| Ticket Reports, a text output whose file changed | re-read | `POST /api/items/<id>/outputs/<output id>/reread` | no |

**Review findings.** A review in the ticket's Activity tab lists its decided findings: the ones resolved `reviewer-kept`,
`user-kept`, `cited-accepted`, `dispute-accepted` or `user-dropped`, with summary, note and, for `cited-accepted`, the
citation (from the finding's `review-unsettled` event, never parsed from the note). The
ticket's reviews carry them as `decided: [{finding, resolution, summary, note, citation, reopen}]`. The
server fills `reopen` (`{"to": "<resolution>"}`, the resolution a reopen would move the finding to, or `{"refused": "<why>"}`)
from the reopen op's own check (`review_reopen::check`), so the page never offers a move the op refuses. The button is `Have it fixed` for an
accepted finding (it becomes `user-kept`: the lead fixes it) and `Drop it` for a kept one (it becomes `user-dropped`); with
a refusal, or on a page without a token, it is disabled and shows the reason. A second click while a write runs is ignored.
After a write the panel reads the ticket again and the board reloads; a refusal shows its text under the header.

## 7c. The History tab

The third view, `history` (`#history` in the URL), lists every item in `done` or `cancelled`, newest finish first. Its code is
`Store::backlog_history` (`store/src/history.rs`, the filters and the keyset in one SQL query, so a long history is never
loaded whole), `/api/history` in `ops/dash.rs` and the page files `dash/history.js` and `dash/history.css`.

- **Finish time**: the item's `done_on`, stamped on a done and on a cancelled move alike (the local date of its last update when
  it is missing); no column is added, no migration.
- **Rows** show `#id`, the text (struck through when cancelled), a `✓ done` chip with a blue edge or a `✕ cancelled` chip with
  a violet edge, the finish date, the project, `in epic #N`, the linked task's name and the done note, with each URL in it a link
  (opened in a new tab with `noopener`). Colour is never the only cue: the chip names the outcome.
- **Epics**: an epic row has a button `show N children` that loads its finished children (`epic=<id>`, their own outcomes) under
  it. Without an epic or text filter, the children of a finished epic are left out of the list, because their epic row holds
  them; the children of an epic that is still open are listed with an `in epic #N` chip.
- **Filters**: outcome, epic, from and to dates, a text box, and the header's project select; "clear filters" resets them. They
  live in the URL hash (`#history&epic=250&outcome=done&from=2026-11-01`), so a view can be bookmarked. The board's epic lane
  and its Finished strip open the tab with their filter through the `dash-open-history` event.
- **Paging**: 50 rows a page and a `load more` button; the cursor is the last row's `<finish date>:<id>`, so a page is never
  repeated or skipped while items finish meanwhile.
- **Reopen**: a button on every row, shown only when the page holds the write token (section 8a). It sends
  `POST /api/items/<id>/reopen` with the token and its header through `headworkWrite`, as the user; the item goes back to the
  Backlog and the list reloads. A refusal is shown in the row.
- **Live**: on the stream's `change` line the first page reloads, at most once a second, and only while the tab is shown and no
  further page was loaded.

## 7d. The Backlog tab

The header's views are `graph | backlog | board`; the chosen one is kept in the address (`#backlog`, `#board`) and in
`localStorage`. The Backlog tab (`dash/backlog.js`, `dash/style.css`) replaces the old read-only drawer and its header
button; `/api/backlog` stays and feeds it (`?status=open`, polled every 30 s while the tab is shown, and not while an
input has focus).

- **The list** holds the ideas: top-level items (no epic) with status `backlog` and no go; an epic's
  children stay out of the top level, and so does an item with a go, which is a To Do card on the board. A top-level item with no go blocked `depends` (returning to the backlog) is still an idea: the tab lists it with a chip `waits for #N`, and On hold holds only the ones with a go and the in-progress ones. Under an epic that is
  in the backlog and has no go, the tab lists its open children nested and indented (status `backlog`, or blocked
  `depends`): id, text, a chip `waits for #N` for the open dependencies, and only a Cancel button, since the epic is
  given its go or analyzed as a whole and its children follow it. The epic's Go button gives it the go, which moves the epic's children to the
  board's To Do (the children of an epic with a go are planned cards, section 7a), so they leave the tab. The page reads
  `?status=open` for this, and the server is unchanged. A child matching the text search shows its epic. An epic's row and its nested children carry the epic's board colour: the same palette classes (`epic-c<N>`, `kanban.css`), a left border and an epic chip, with `N` the `color` of the matching entry in `/api/backlog` `epics`; an item outside an epic has no colour. `epics` lists every epic whatever statuses the request asked for (a done epic keeps its rank), through the core function the board uses (`epic_tags_of`), so a colour equals the one in `/api/kanban`. A row shows its id, text, project, owner, an `analyzed` badge (its id is in the answer's `analyzed`: an analysis
  was logged), epic, `not before` and `due` marks and notes. Filters: project (also the header's project box), owner, stage
  (not analyzed, analyzed, by the same `analyzed` list) and a text search.
- **Add idea**: a project box (the projects of the header's box and of the items) and a text box send `POST /api/items`
  (`{project, text}`). What is typed and the chosen project stay through every redraw and a refusal, and clear only when
  the idea is added.
- **Per row**: Go (on an analyzed item `POST /api/items/go` with `{ids: [id], on: true}`, the path of `backlog edit --go on`: the idea becomes a To Do card, leaves the
  list, and the item runner starts it when it is ready; on an idea never analyzed `POST /api/items/<id>/start-now`, the Start now action, since the server refuses a go before an analysis), Analyze (`POST /api/items/analyze`, not for the user's own items, which the server refuses), Start
  (`POST /api/items/<id>/start`, only for an id in `startable`; an idea never analyzed has no Start, as the user's answer Q1
  says, `docs/backlog.md`, section 15) and Cancel (`POST /api/items/cancel`, after a confirm).
- **For a selection**: a checkbox per row and one for every idea shown; Analyze selected sends one `ids` list of the
  agent's items, Start selected starts the startable ones one by one and stops at the first refusal, Cancel selected sends
  one `ids` list after a confirm. A selection ends in one message: the refusals with their reasons, or what was started.
- **Item editing** (`docs/decisions/2026-12-07-dashboard-item-editing.md`): an Edit button opens a drawer under the row: text, project, owner, not before, due and a note line, the allowed commands (one per line, `allow_ask`; read from `GET /api/items/<id>`) (Save sends only what changed, a cleared date as `null`, to `POST /api/items/<id>/edit`), the dependencies as `#N ×` buttons (`undepend`) with an Add dependency box (`depend`), and a block box (reason, note: `block`; Unblock when blocked). A go checkbox per row sets that item's go; Go and Clear go act on the selection (`POST /api/items/go`; a never analyzed item is refused with its reason). Rows are draggable: dropping one on another puts it before that row (`POST /api/items/order`), and the item runner starts the items with a go in that order. The board's cards keep opening the ticket panel (7e).
- Writes go through `headworkWrite` (token and header, section 8a). Without the page's token the tab is read only: no Add
  box, checkboxes or buttons, and a line says to open the page with `headwork dash --open`. A refusal or failure is shown
  beside the row or under the Add box with the server's own text; a successful write reloads the list, so an idea sent
  to analysis leaves it for the board's In progress column. The 30 s reload waits while a text box has focus, and a failed
  reload keeps the list and says so.

## 7e. The ticket panel

A click on a board card (or Enter on it), or a URL `#item=<id>`, opens the ticket panel: an `aside#ticket` on the right of the
page. Its width is its own: 520 px by default, dragged on the left edge (the divider; 280 px up to 85% of the window, re-clamped when the window
resizes) and remembered under `headwork-ticket-width`, apart from the graph's node panel (`--side-w`, `headwork-side-width`). There is no full-width
button. The layout follows the real width: below about 760 px the sidebar sits above the text and the body scrolls as one; from 760 px the sidebar
is a column beside the text (a CSS container query on `#ticket`), each side scrolling on its own. `Esc` or `✕` closes it for good, the URL goes
back to `#board` and the board drops its dependency outline (section 7a) at once. Switching to another tab (graph, history, backlog, machine) only hides it: the open ticket, tab, filter, opened outputs and
scroll offsets stay, no reload is scheduled while it is hidden, and back on the board it comes back with `#item=<id>` in the URL and reads the
ticket once. A page reload reopens the ticket from `#item=<id>` at the Description tab, top (nothing is kept in `sessionStorage`).
The scroll offsets of the real scroll containers (`.tk-body` narrow, `.tk-main` and `.tk-side` wide) survive every refresh. It is one view of one source,
`GET /api/items/<id>` (`Store::item_view`), read again on the stream's `change` line at most once a second, and while no input
of the panel has the focus. The files are `dash/ticket.js`, `dash/ticket.css` and `dash/markdown.js` (loaded before
`kanban.js`, which calls `window.ticketOpen` and exposes `window.kanbanCardOf(id)` for the stage label and the task's
effort and tokens). It writes text only, like the other pages.

- **Dependencies**: the Depends field and the Children & deps tab show each dependency's `label` (`idea`, `analyzed`, `working`, ...). With a token a `Waits for` block above the tabs lists the item's ready frontier (`frontier` of the item view): one checkbox per dependency that has an action, checked by default; paused and held dependencies are unchecked and disabled with the reason. `Start selected (N)` asks a `window.confirm` naming each dependency and its action, posts `/api/items/<id>/start-deps {ids}` once and shows the per-dependency results under the block.
- **Header**: `#id`, the short `title` (else the first 70 characters of `text`), the stage label, a blue `● unread` chip when
  the item's `unread` count is above 0 (also on a read-only page), and the buttons the item's state allows (the table of
  section 7b; none without a token). With a token a `Mark read` button stands next to an unread item and `Mark unread` next
  to a done item that holds a report, plan or decision output and is read. Opening such an output on an unread item posts
  `/api/items/<id>/read` once, after its text has loaded, and refreshes; a page without a token posts nothing. A card shows no review panel or findings of its own any more, and no
  expanding notes.
- **Sidebar**: up to 15 fields, each hidden when empty: Project, Type, Stage, Status (a block reason in words), Assignee (the
  live task, a link to it in the graph), Owner, Model (with the effort when the board has the task), Review (planned level and
  the running round), Epic, Depends (each with its stage mark, a link to that ticket), Dates (due, not before, done), Created,
  Tokens, Pull requests (checks, conflicts, review state) and Tasks. `more` holds respawns, section, task kind, task and item
  ids and a link to the JSON.
- **Tabs**, a tab with nothing in it is not shown:
  - **Description**: the analysis block (section 7b) while the item waits for a decision, then the long `text` when it says more
    than the title, the `brief`, `notes`, block note and done note, all as Markdown.
  - **Reports**: every current output but the `decision` and `review_summary` ones (the Activity tab holds those); a click opens
    the output below its row. A text output shows its stored body as Markdown, read from `/view` for `X-Headwork-Disk`: when the
    file `changed` the row says so and, with a token, offers **re-read**; `missing`, `unreadable`, `unknown` and `not-served` are
    named. A `preview` or `render` shows its image or video from the `file` route; a `link` its URL when it is `http(s)` or
    relative. The outputs it replaced are behind `replaced (n)`, and an epic lists its children's reports under their own heading.
  - **Activity**, newest first, filterable (everything, asks, reviews, recaps and reports): an **ask** with its answer, once (the
    `decision` output copied from it is not listed); a **review** with outcome, findings by resolution and the decided findings
    with their reopen buttons (its `review_summary` output is not listed); a **recap** merged with the report of the same task
    within ten minutes of it, a report alone otherwise.
  - **Children & deps**: the epic's children, what the item waits for and what waits for it, each a link to that ticket.

**Markdown** (`dash/markdown.js`) builds DOM nodes with `textContent` only, so a raw `<script>` or `<img onerror>` in a report is
shown as text and never parsed. It reads headings, paragraphs, bullet and numbered lists (nested), tables, block quotes, fenced
code, rules, and inline code, bold, italics, links and images. A link is an anchor only when it is `http(s)` or relative: no
other scheme (`javascript:`, `data:`, `file:`), no blank or control character inside it (a browser drops a tab in `java\tscript:`),
no `//host`, `\` or `#` start; anything else is shown as its text. An anchor opens in a new tab with
`rel="noopener noreferrer"`. An image is drawn only when its source names the path (or the end of the path) of one of the item's
`preview` or `render` outputs, and then from that output's `file` route; any other image, a remote one included, is replaced by
its alt text, so a report never makes the browser fetch from elsewhere. A paragraph over 20,000 characters and a nesting over
eight levels are shown as plain text.

## 8. Security

- Binds `127.0.0.1` only; a `--bind` other than loopback is refused. The phone reaches it through `tailscale serve`,
  which forwards to that loopback port (section 8b); nothing else listens off loopback.
- Reads go through a `query_only` connection; the only writes are the backlog routes of section 8a, which never touch a
  task except through the backlog's own ops, and the task and machine actions of section 8c, each through the op the CLI
  runs.
- No message bodies, prompts or transcripts are ever served, only what the store already holds (reports, recaps,
  ask questions, finding summaries) plus the new message summaries.
- A preview or render is served only by output id: the path comes from the store row of that item, a kind that points at a
  file and an extension of an image or video, so the route reads nothing the request names and never serves HTML, SVG or
  text.
- An output's text is served only by output id on `/view`, always as `text/plain` with `nosniff` and the page's CSP, so a stored `<script>` is shown as text and never runs. The body comes from the store; a file is read only through the checks of section 6, whose lexical root check comes before any file system call, so a stored path outside the notes folders (a UNC share included) is never touched, not even to compare it. What stays open, accepted because the notes folders are the user's own and their writers could paste any text as a body anyway: a hard link inside a notes folder, and a writer there that swaps a folder on the path for a junction between the canonicalization and the open, so the open follows it outside (std offers no safe way to ask an open handle for its final path or a stable file id on Windows).
- The ticket panel renders Markdown from the store through `dash/markdown.js` (section 7e): text nodes only, `http(s)` and relative links, images only through the `file` route of the item's own outputs.
- `Host` header checked against `127.0.0.1:<port>` and `localhost:<port>`, or a tailnet name with Tailscale's login
  header (section 8b); this blocks DNS rebinding.

## 8a. Backlog writes

The idea flow's buttons (`docs/backlog.md`, section 15; phase F3 of the proposal
`S:/Code/notes/kanban-idea-flow-proposal-2026-11-28.md`) write through these routes, all `POST`, JSON in and out
(`ops/dash_write.rs`):

| Route | Body | Runs |
|---|---|---|
| `/api/items` | `{project, text, notes?, section?, kind?, model?, review?, close?, merge?, migration?, scene?}` | `backlog add`; the flags the user chose are stored as the item's plan (`ItemPlan`), each checked against its words (`model` opus, sonnet, haiku or fable; `review` 0 to 3; `close` confirm, silent or auto-when-clean; `merge` ask or auto; `kind` a lowercase word) with 400 for a bad one; a flag left out is the flag table's at the start; `migration` is a bool and `scene` a string, trimmed, blank is none. The answer's `items[0]` begins with `#<id>` |
| `/api/items/<id>/start-now` | `{}` | `ops::backlog::start_now` (`headwork backlog start --now`): the user's go on an item never analyzed. It spawns a plain task from the item's own text and the stored plan, the flag table for every flag left out, the brief from `core::backlog::item_brief` with no analysis, linked by a move of `MoveVia::StartNow` whose `backlog-moved` event has the reason `start now: the user's go, no analysis`; a planned review is recorded as decided by `user`. Refused with 409 (a typed `Refusal`) for a kind `[dispatch] start_now_kinds` (default `code`, `explore`) does not list, an epic, an epic's child, the user's own item, an item not in the backlog and an item already analyzed (its `start` takes it from its plan) |
| `/api/items/analyze` | `{ids: [..], note?}` | `backlog analyze` |
| `/api/items/cancel` | `{ids: [..], reason?}` | `backlog cancel`, each id on its own |
| `/api/items/<id>/outputs/<output id>/reread` | `{}` | `output_view::reread`: reads the file the output's stored path names through the viewer's checks (inside a `[hooks] brief_writable` root, `.md` or `.txt`, no symlink, at most 512 KiB, UTF-8) and, when its text differs from the output's body, stores it as a newer output of the same kind, title, task, URL and facts that replaces it (created by `user`); `{output, changed}` answers with the id of the current output; 409 for an output of another item, a replaced one, a kind that points at a file or carries no text, no path, a missing file or one a check refuses |
| `/api/items/<id>/edit` | `{text?, title?, project?, section?, owner?, not_before?, due?, append?, parent?, go?, brief?, task_kind?, model?, review?, merge?, close?, effort?, allow_ask?, migration?, scene?}` | `backlog edit`; `allow_ask` is a list of user-only commands that replaces the item's allowed commands (an empty list clears them; the write acts as the user, each command is checked, 409 when not); `migration` is true or false and a blank `scene` clears it; an absent field stays, `null` clears `section`, `not_before`, `due` and `parent`; dates are `YYYY-MM-DD`, `review` 0 to 3; an unknown project, a go on an item never analyzed and a bad parent are 409 |
| `/api/items/<id>/depend` | `{on: [ids]}` | `backlog depend`, all or nothing; itself, a cancelled item and a cycle are 409 |
| `/api/items/<id>/undepend` | `{on: id}` | `backlog undepend`; the item is unblocked when nothing else is waited for |
| `/api/items/<id>/block` | `{reason: "decision" \| "event", note}` | `backlog block`; the note is required, and no other reason is the user's to give; `unblock` takes it back |
| `/api/groom` | `{project}` | adds a groom ticket in the project and starts its read-only explorer (`docs/backlog.md`, section 21); 200 with the ticket and its task |
| `/api/items/go` | `{ids: [..], on}` | the go of each id on its own (the multi-select's Go and Clear go), `results` per item as for cancel: 200 when one was set, a refused id (never analyzed) says why |
| `/api/items/order` | `{id, before?}` | `ops::backlog::order`: puts `id` right before `before`, or last, in `position` (section 7d, `docs/backlog.md`); an unknown id or `before == id` is 409 |
| `/api/items/<id>/start` | `{}` | `ops::backlog::start_or_approve`: `backlog unblock` of an analysis under review, else `backlog start` (refused for an idea never analyzed) |
| `/api/items/<id>/reanalyze` | `{note?, answers?: [{n, answer}]}` | `backlog analyze` with the note and answers as one note line (its guard takes an idea or a blocked item) |
| `/api/items/<id>/later` | `{}` | `backlog later` |
| `/api/items/<id>/start-deps` | `{ids?}` | `ops::backlog::start_deps`: runs the action of each ready-frontier dependency of the item (Analyze, Start, Approve, Retry, Start epic, Resume) on its own through the existing ops; `results` per dependency, 200 when at least one started, 409 when none did. Without `ids` the whole frontier minus the paused and the held; an id off the frontier is refused. The `Start selected` button of the ticket's `Waits for` block (`docs/backlog.md`, section 11) |
| `/api/items/<id>/drop-cancelled-deps` | `{}` | removes the cancelled dependencies of an item and unblocks it; refused with 409 unless the item is blocked `dep_cancelled` (the `Drop dependency` button of a Needs you card) |
| `/api/items/<id>/retry` | `{}` | `ops::resume_backlog::retry`: the resume's respawn (brief, handoff, undo, respawn count) for a plain top-level item blocked `task_lost` or `partial` that was analyzed or whose lost task's brief file is still there, admitted by the core guard `retry_refusal`; an item that lost its analyzer, an epic, an epic's child and an item never analyzed with no brief left are refused with 409 (re-analyze it) |
| `/api/tasks/<id>/cancel` | `{}` | `ops::close::drop_and_close` (the op of `/api/tasks/<id>/drop` section 8c): drops any task that is not over and its parts, records one `drop-reason` event (`cancelled from the dashboard`), closes it and pumps the queue; answers `{task, state, pending, parts, dropped}` (the close's state and what it still waits on, the parts and the tasks the drop took). A task already dropped is only closed, with no second drop or `drop-reason`; a close that fails after the drop says `was dropped, but closing it failed: press Close on the task`. The Cancel task button of a card, the ticket and an unlinked task (a Cancel item button on a card and the ticket cancels the item itself, `POST /api/items/cancel`). The item it worked on is then blocked `task_lost` and can be retried |
| `/api/items/<id>/unblock` | `{}` | `backlog unblock` |
| `/api/items/<id>/reopen` | `{}` | `backlog reopen` |
| `/api/items/<id>/read` | `{}` | `ops::unread::read` (actor user): marks the item's results read, an epic's children with it; logged as a `dash-write` of action `read`, and the store logs `item-read`. The ticket's `Mark read` button, and opening a report, plan or decision output on an unread item |
| `/api/items/read-all` | `{}` (any field is 400) | `ops::unread::read` with `ReadTarget::All` (actor user): marks every result unread at the time of the post read, as `headwork read --all` does, and answers `{marked: [ids]}` (empty when nothing was unread); logged as a `dash-write` of action `read-all`, and the store logs one `item-read` per item. The Unread results strip's `Mark all read (N)` button, after its confirm. The worker guard refuses it like the other bulk routes |
| `/api/items/<id>/unread` | `{}` | `ops::unread::unread` (actor user): clears the mark; logged as action `unread`, and the store logs `item-unread` (the ticket's `Mark unread` button) |
| `/api/findings/<id>/reopen` | `{note?}` | `ops::review_reopen::reopen`, the op of `headwork review reopen` (`docs/review-flows.md`, section 19), for one finding the review decided without the user; logged as a `dash-write` event of action `reopen-finding` with no items; the op's refusals (unknown finding, one that cannot move, a drop on a finished review) are 409 with its text |

The page's new-ticket form (the Backlog tab) sends the first row, with the flag drop-downs; its `Add and start now` button and
the `Start now` button of an idea or ticket never analyzed ask for a `window.confirm` that lists the flags (a default is the
flag table's), then send the add and the `start-now` write, so the user sees what runs before it does. Both writes follow the
admission, the write lock and the `dash-write` event below like any other (`docs/decisions/2026-12-07-start-now.md`).

A write answers:

- 200 with the op's change (`results` per item for analyze and cancel, 200 when at least one item was done);
- 409 with the guard's or op's text when it is refused;
- 500 when the store, the disk, the config, the terminal host or another adapter failed; when a spawn after the move
  failed, a task was spawned and runs unlinked (a start, an analysis, or a retry), or the pane of the write's own task
  could not be opened. For those after the move the body still holds the change, and `error` says what failed. A failed
  pane of another queued task the pump touched, an uncounted retry and a lost analysis note are a `warning` beside a 200.
  For analyze and re-analyze an item whose analyzer could not be spawned at all is that item's `refused` in `results`,
  so a batch where none started answers 409 whatever the cause. A cancel gives each refused item its own `status` in
  `results` and answers 500 when any item failed with 500, else 200 when one was cancelled, else 409;
- 503 `{"error": "another write is running; try again"}` when another write holds the lock;
- 400 for a body that does not parse, has an unknown field or passes a limit (100 ids, 2,000 characters per text, 20
  notes or answers); 413 for a body over 16 KiB; 403 or 415 when it is not admitted.

Which failure is 500 is decided fail safe (`actions::failure_status`): the first typed cause in the error's chain
decides, a `StoreError` by an exhaustive match of its variants (refusals 409, broken data or SQLite 500), an I/O, JSON,
config or adapter error 500. An op's own refusal is a typed `ops::refusal::Refusal` (a kind: not found, wrong state, guard
or bad input; all answer 409), so an error with no known type is a fault and is 500, never guessed from its text.

Admission, in order, against a hostile page in the user's browser (a plain form post, a `fetch`, DNS rebinding):

1. The `Host` header names this loopback server, or a tailnet name `tailscale serve` forwarded (sections 8 and 8b), so a
   rebound name never reaches a route.
2. An `Origin`, when sent, is exactly `http://127.0.0.1:<port>` or `http://localhost:<port>`, or exactly
   `https://<name>` for a request that came through the tailnet name `<name>`; `null` and every other origin are
   refused. A `Sec-Fetch-Site`, when sent, is `same-origin` or `none`.
3. `Content-Type` is `application/json`: a form post (urlencoded, multipart, text/plain) is refused with 415.
4. `X-Headwork-Token` holds the dashboard's token, compared in constant time.

The custom header and the JSON type make any cross-site `fetch` need a preflight; the server answers `OPTIONS` with 405 and
sends no CORS header, so the browser never sends the write. No `GET` has a side effect.

The token is 32 bytes from the system's random source (two version-4 UUIDs, 244 random bits) and outlives the server
(backlog #465): a server starts with the token saved in `<home>/dash-token-<port>` and makes a fresh one only when none is
saved (or the file does not hold one), so a page or a phone link opened once keeps writing across restarts, updates,
`park` and `resume`. `headwork dash` prints `http://127.0.0.1:<port>/#t=<token>`; with `--open` the server opens that address
itself, after it has bound the port and saved its token, so the page never races a server that is not up yet and is
writable even when the save failed. The caller that starts the server (`ops::dash::DashStarter`, the tick) makes
and saves nothing: it starts `headwork dash --port <port>`, with `--open` when `open` is set. The replacement an update
starts (`--takeover`) takes the saved token like any start; `--keep-token`, which older servers still pass it, is accepted
and ignored. The token never travels in an environment variable, which children would inherit, and is never logged:
no event, recap, board or `GET` answer holds it, only the line `headwork dash` itself prints and the address `--tailnet`
prints. Each server, once it has bound the port, follows that file (`Writes::follow_saved`), at once and then every 2 s: a
different token there is adopted (so a rotation made while the server was starting wins over the token it read before
binding), a missing file or one that holds no token is written again with the token held (written whole, renamed into
place), and a file that exists but cannot be read (a scanner holding it, access refused) is left alone, so a rotation is
never written over. A failed save leaves the file as it was. A start that finds the file present but unreadable fails
instead of serving a token no page holds. Each adoption, restore, first failure and recovery is a line, never with the
token, in `<home>/dash-<port>.log` (`dash_write::log_note`), since a server headwork starts has no console. So `headwork dash --open` on a running server checks the saved token against that server with a
side-effect-free probe (an admitted `POST /api/items` with the body `[]`, which the body parse answers 400 before any lock,
store access or event, while a wrong token is 403) and opens the page with it only when the server accepts it; when none is
saved, or the server does not accept it, it opens the read-only page and says so, so stop that server and run
`headwork dash --open` again for a writable page. On Unix the file is created 0600; on Windows it inherits the home folder's access
list, which in the user's profile admits the user, the system and administrators (the same reach the store itself has;
`docs/decisions/2026-12-04-dashboard-token-persists.md`).

A fragment is never sent in a request, and no `GET` answer holds the token, so a page that can read the board cannot
write.

Rotation: `headwork dash [--port P] --rotate-token` writes a fresh token to the file and, when a server runs on the port,
waits (up to 8 s) until that server accepts it; from then every page and phone link with the old token is read only (a
write gets 403 naming `headwork dash --open` on loopback, `headwork dash --tailnet <name>` through the tailnet). It starts
and opens nothing and prints no token: open the page again with `--open` or `--tailnet`. With no server running, the next
start takes the new token. A server from a build before #465 does not follow the file; the command then fails after the
wait, with the new token already in the file, and says to restart that server, which then takes it. Rotate when a link
may have leaked (a screenshot, a shared phone) or a device left the tailnet. The page keeps the token in `localStorage`
(`headwork-token`, `dash/token.js`), so "kept across restarts" means the browser, the tab and the server (a tick-started one
opens no page) can all restart and the bare address still writes; a token an older page left in a tab's `sessionStorage`
is moved over. A write answered 403 (a rotated token) removes the stored token and the page turns read only. Every tab then
shows a read-only banner naming `headwork dash --open` (`--tailnet <host>` over https). A browser profile that others share
keeps write access until `--rotate-token`
(`docs/decisions/2026-12-09-dash-token-localstorage.md`).

What the token adds beyond the origin checks: a request with no `Origin` (any non-browser client, another account on the
machine) needs it. What it does not stop: the user's own processes, which can read the file, and could open the store
anyway. That includes headwork's own worker sessions, which the guard keeps off `headwork backlog` writes
(`worker-backlog-cli`) and, with `worker-dash-write`, off a loopback write to `/api/items`,
`/api/findings/<id>/reopen`, the task routes (`/api/tasks`),
the ask answer (`/api/asks`), the groom route and the machine routes (`/api/clean`, `/api/reap`, `/api/park`, `/api/resume`, `/api/dispatch/pause`, `/api/dispatch/resume`),
off any command naming a
`dash-token-*` file, and off any `headwork dash` over the user's home folder: every form but `--help` alone, unless a
throwaway `HEADWORK_HOME` (not one ending in `.headwork`) reaches that dash command, set in front of it or of its launcher,
or exported earlier in its own shell or one that encloses it, not in a pipeline, a group, a skipped `&&`/`||` element or
after it (`docs/decisions/2026-12-07-dash-home-reach.md`), so `--tailnet`, `--open`, `--rotate-token` and a server on any
port, which would print, open, rotate or serve with the user's kept token, are refused, while
`HEADWORK_HOME=$TMP/h headwork dash --port 8799` previews over a home of the worker's own
(`core/src/guard/dash_write.rs`; shadow: `worker-dash-write` logs until its mode in code changes or `[hooks] enforce` is on; the
unmanaged sessions are not covered; a Read of a token file is guarded too, and a PowerShell call gets all
three checks, `$env:HEADWORK_HOME = '..'` counting as the throwaway home only when it comes before the dash). `dash/token.js` runs first: it
moves the token into `localStorage`, takes it out of the address bar, and offers `headworkWrite(path, body)`
and `headworkCanWrite()`; a tab opened without it stays read only.

Each admitted write tries the server's write lock (one write at a time, so a double click cannot start two tasks for one
item; an update's restart waits for the write in flight and keeps new ones out). A write that finds it held is answered
503 at once and logs nothing, so no request worker ever waits on another write. Holding the lock, it opens the store writable for that call,
loads the config, and runs the same `ops::backlog` function as the CLI with actor user, then logs a `dash-write` event
(`{action, items, status, error?, warning?, refused?}`), so the event log tells a dashboard write from a CLI one, refused
or not. A request refused before admission (403, 413, 415, 400) writes nothing, not even an event, so a hostile page
cannot fill the store, and neither does a 503; an admitted write that fails before its op runs, because the home, the config, the store, the
terminal host or the headwork program cannot be found or opened, answers 500 without an event, since the store it would log to may be what failed. The
server sends a write's response before it releases the lock (`dash_write::HeldAnswer`), and an update's restart takes the lock before it exits. No route reaches a task other than through those ops: a start or retry spawns the item's
task, an analyze its analyzer, and a cancel drops the item's own live task first, as `backlog cancel` does.

## 8c. Task and machine actions

What only the orchestrator could do before it was removed (epic #223, child C4; `docs/decisions/2026-12-07-dashboard-task-actions.md`) are
routes too, `POST`, JSON in and out (`ops/dash_actions.rs`), with section 8a's admission, write lock, body limits, status
mapping and `dash-write` event; the event's `action` names a dry run and a force apart (`clean-dry-run`, `reap-dry-run`,
`force-close`) and carries `task` for a close or a drop. Each runs the op of the CLI as the user and, for a task action, the
queue pump after it (a pane the pump could not open, or the pump failing, is a `warning`). All of them act outside the
store and are refused over a sandbox home.

| Route | Body | Runs |
|---|---|---|
| `/api/asks/<id>/answer` | `{choice}` | `ops::answer::answer` (`headwork answer`): `choice` is an option's number from 1 or its whole text; the answer is recorded as the user's and carried out at once (a closing task's worktree kept or deleted, the close finished). 409 for an unknown ask, one asked in a session's own dialog, one that no longer waits, or a choice that names none of its options |
| `/api/tasks/<id>/close` | `{force?}` | `ops::close::close` (`headwork close`), a lead's parts first; with `force`, `close_forced` (`headwork close --force`): only a task stuck in `closing` whose pull requests are all merged, or a dropped one with none, with no live job (409 otherwise, with the reason). Then the dependencies are refreshed |
| `/api/tasks/<id>/drop` | `{reason?}` | `ops::close::drop_and_close`, the op of Cancel task: drops the task and its parts, records the reason as a `drop-reason` event (`dropped from the dashboard` when none), and closes it; answers `{task, parts, dropped, close}`. A task already dropped (an earlier drop whose close failed) is only closed, with no second `drop-reason`; a close that fails after the drop says so (`was dropped, but closing it failed: press Close on the task`). 409 for a task that is over. `/api/tasks/<id>/cancel` (section 8a) stays the board's Cancel task |
| `/api/clean` | `{dry_run, gc?}` | `ops::clean::clean` (`headwork clean [--dry-run] [--gc]`), answering its report; `dry_run` is required, so `{}` is 400. A dry run whose report holds a failure (a project that cannot be read) is a `warning` beside a 200, so the page can still list and confirm; a real run's failed removal or `git gc` is 500, its body still holding the report |
| `/api/reap` | `{dry_run}` | `ops::reap::reap` (`headwork reap [--dry-run]`), answering its report (`ended`, `spared`, `shells_judged`); `dry_run` is required. As for clean: a dry run's failure is a warning, a real run's failed kill is 500 with the report |
| `/api/park` | `{deadline_s?}` | from `normal`, only starts the detached `headwork park --deadline N --home <home>` (`ops/detached.rs`; `deadline_s` 30 to 3,600, else 300); the dashboard records no park. The process begins the park itself (`Store::begin_park`, a compare-and-set from `normal`), as `headwork park` by hand does, so a process that dies before it begins leaves the machine `normal` and nothing is taken back. The live process holds the file lock `<home>/park.lock` for its whole run, and a second park process that cannot get it refuses ("a park is already running"). A detached start first writes `<home>/park.starting` with the current time (removed when the spawn fails); for 30 s after it (`PARK_START_GRACE`) a free lock still counts as a park starting. In any mode, Park is 409 ("a park is running or starting") while the lock is held or the marker is that young, and never starts a second process; the park process removes the marker once it holds the lock. A Park while the machine is `parking` with neither (the park is stalled: its process died) moves the deadline (`extend_park`) and starts a process that carries it on. 409 when `parked` or `resuming`. Answers `{started: "park", pid, log}`, with a `warning` when the process started but its `detached` event could not be logged; the process writes its output to `<home>/park.log`; logs `detached` |
| `/api/resume` | `{}` | starts the detached `headwork resume --home <home>` (output in `<home>/resume.log`) and logs `detached`; answers `{started: "resume", pid, log}`, with a `warning` when the process started but its `detached` event could not be logged; 409 while a park runs |
| `/api/dispatch/pause` | `{note?}` | pauses dispatch (`Store::pause_dispatch`, `docs/internals.md`, "The dispatch pause"): nothing new starts and nothing stopped comes back; a second pause keeps `since` and updates the note. Answers `{dispatch, text}`; the header banner and toggle on the page (`dash/dispatch.js`) read `/api/machine` and call this and the next route |
| `/api/dispatch/resume` | `{}` | clears the pause and the one-task overrides and runs the queue and the runners once; answers `{dispatch, text, pumped}`; a no-op while dispatch runs |
| `/api/console` | `{new?, project?, session?}` | `ops::console::open` (`headwork console`): opens a console in the host's `headwork console` workspace, or focuses the newest live one; `new` starts another, `project` runs it in that project's main checkout (an unknown one is refused, naming the known ones), `session` focuses that live console instead (not with `new`, a 400); answers `{outcome: "opened", workspace, surface, title}`, `{outcome: "focused", session}`, or `{outcome: "running", session}` for a console started with `--here` outside the host, which it cannot focus. A host that is down is a 500 with the reason |
| `/api/desk` | `{new?, project?, session?}` | `ops::console::open` over the desk profile (`headwork desk`): the console route's twin, opening a desk in the host's `headwork desk` workspace or focusing the newest live one, with `new`, `project` and `session` as for the console; model and effort come from `[desk]` (Opus, high by default); answers `{outcome: "opened", workspace, surface, title}`, `{outcome: "focused", session}` or `{outcome: "running", session}` |

The page's Machine panel reads `GET /api/machine` (section 6) and offers these: the mode, Park and
Resume, the newest park with its resume summary rendered through `dash/markdown.js`, the desks (each live one with its title, project and age and a Focus button; New desk with a project pick) after the consoles (each live one with its title, project and age and a Focus button; Open console while none runs; New console with an optional project pick), the tick's waiting asks with
one button per option, and Clean and Reap. The destructive ones confirm in the page and list what changes: Clean and Reap post
the dry run first, show what it would remove or end, and post `dry_run: false` only on the user's OK (nothing is posted
when the dry run lists nothing); an answer whose option deletes a worktree names the task and says its uncommitted changes
go with it; Cancel task (the `/cancel` route, the same drop) lists the parts it takes along, from the board's own `parts`
and `asking_parts`; Force close says a worktree the remove command refuses is kept on disk. A task's card and ticket carry
Close (and Force close while it is `closing`) beside Cancel task; a task that is `dropped` but not yet closed (a drop whose
close failed) shows a Close button alone, which finishes the close. When the park is stalled, Park stays enabled and its confirm
ends "The last park stopped before it finished: this carries it on"; while `park_running` is true it is disabled.
`/api/tasks/<id>/drop` has no button of its own: it is
the API form of Cancel task that records the caller's reason, for a script or a later page.

**Park and resume.** Neither handles an orchestrator any more: the park asks no one for its recap
and closes no pane of it, the resume opens none. The user hears of them from headwork itself: a finished park sends a host
notification (sessions parked, safe to restart or not; `park::parked_notice`), the resume sends one naming its summary
file `recaps/park-<id>.md`, and the Machine panel shows the mode and that summary.

**The tick's reap.** The tick has its own `reap` stage, shadow first under `[hooks] enforce`
(`docs/decisions/2026-12-07-reap-as-tick-stage.md`); the Reap button runs the same op on the user's click, with a dry run
first, listing what it would end and what it spares, with the reason.

## 8b. From the phone, over Tailscale

Backlog #432 (epic #223, grill decision 2): every dashboard action works from the phone, so the orchestrator session could
go (it was removed on 2026-12-08). The PC's own dashboard is reached over the user's tailnet; there is no server copy (the cancelled #308) and no public
endpoint. Decision: `docs/decisions/2026-12-04-dashboard-over-tailscale.md`.

How it is wired:

- `headwork dash` keeps binding `127.0.0.1` only. `tailscale serve --bg <port>` on the PC (the user's step, migration note
  `2026-12-04-dashboard-over-tailscale`) answers `https://<machine>.<tailnet>.ts.net` on the tailnet only, with
  Tailscale's certificate, and forwards each request to the loopback port.
- `ops::dash::reach` admits a request that names a tailnet name only with a non-empty `Tailscale-User-Login`: `tailscale
  serve` sets it to the login of the tailnet user who sent the request and strips any copy a client sends. Funnel
  (public) traffic and tagged devices never get it, so a `tailscale funnel` by mistake still serves nothing. A tailnet
  name is `<machine>.<tailnet>.ts.net` in lowercase letters, digits and hyphens, optionally with `:<port>` for an HTTPS
  port other than 443 (`is_tailnet_host`); no config key lists it. `tailscale serve` forwards the `Host` the browser sent,
  so that is the one rule: a loopback `Host` is always a straight loopback request.
- Writes admit exactly the origin `https://<name>` for a request that came through `<name>` (section 8a, step 2); the
  loopback origins are not accepted there, and a tailnet origin is not accepted on a straight loopback request. The
  fetch site, JSON type and token rules are the same.
- The token is the loopback one: in the URL fragment, never in a `GET` answer. `headwork dash --tailnet <name>` prints
  `https://<name>/#t=<token>` with the token the running server saved, after the same side-effect-free probe as
  `dash --open` confirms the server accepts it (a stale file or a server that has not saved yet is refused, nothing
  printed). The token is kept across server runs (section 8a, backlog #465), so the phone link opened once stays valid
  through restarts, updates and resumes until `headwork dash --rotate-token`; a phone write with an old token is refused
  with a message naming `headwork dash --tailnet <name>`, which the page shows.
- The worker guard `worker-dash-write` matches loopback write URLs and token-file paths, and refuses a worker's
  `headwork dash` over the user's home in any form but `--help` (section 8a), so `--tailnet` cannot print the kept token
  to a worker on any port. A worker reaching the tailnet name would still need the token, which it is kept from reading.
  The throwaway home must reach the dash command itself (backlog #467): `HEADWORK_HOME=x true; headwork dash` stays
  refused. Left open: a `HEADWORK_HOME` that reaches the user's home by another path (a symlink, a variable holding it).

What it adds and what stays open:

- Who can reach the port: every device signed in to the user's tailnet, through `tailscale serve` only. The token is
  their write gate, as it is for a non-browser client on the PC. Tailnet access rules can narrow it to the phone and the
  PC (the migration note's optional step).
- Reads (the board, briefs, recaps, asks) need no token, as on loopback: any device of the user's tailnet that opens the
  name reads them. That is the accepted cost; a tailnet the user shares with other people should limit the port with an
  access rule.
- The PC must be on and awake, and Tailscale running on both ends.
- Never `tailscale funnel` this port: the login check refuses Funnel traffic, but the page and its assets would still be
  one guess away on the internet.

## 9. Milestones (worker-days, one worker each)

| | What | Done when |
|---|---|---|
| D1 (built) | `core/src/graph.rs` (facts → nodes and edges, `state_at`), the `agents` migration and its fill in the usage reader, `to` and `summary` on `SendMessage` events, `headwork graph [--json] [--at T] [--all] [--task <name>]` printing the graph as JSON or an indented text tree | table tests for every node and edge kind; `headwork graph --json` on this machine's store shows the review-flows lead with its parts and subagents (checked 2026-11-23 on a copy of this machine's store: `headwork graph --task headwork-agent-graph-dashboard`, a lead whose level-3 review ran as a part, showed the lead (built then with a box around its session; since 2026-11-23 one node), the part's node, the part's 206 subagents, the review with its flow nodes, and messages both ways between lead and part) |
| D2 (built) | `headwork dash`: `tiny_http` server, `/api/graph`, `/api/node`, the page with Cytoscape.js vendored, layout, colours, side panel, filters, search | the page shows the live board as a graph and matches `headwork board` |
| D3 (built) | live and replay: `/api/events`, `/api/stream`, `/api/range`, the slider, play speeds, message pulses | a task's whole life replays from its first event; a new spawn appears within two seconds |
| D4 (built) | cost and health: size by tokens, tokens by type in the panel, finding and ask badges, review nodes with findings, the hierarchical layout; a trial with a few live tasks, results in `docs/trials/` | the user has watched a real lead, its parts and a review on the page |
| | Total | about 4 |

D1 first; D2 and D3 in order; D4 last. Each milestone is usable on its own: D1 gives a JSON graph any tool can draw.

## 10. Later (not in this plan's milestones)

- **Actions** (the user's answer: read only first; the backlog writes of section 8a are built): answer an ask, send a message to a session, close or drop a task
  from the page, each a `POST` through the same guarded ops the CLI and MCP tools use (`ops/answer.rs`,
  `ops/close.rs`), behind the dashboard's token of section 8a, with actor user and a `dash-write` event, as the backlog
  writes are.
- **Neo4j export:** `headwork graph export --cypher` writes the D1 graph as Cypher `MERGE` statements for ad-hoc queries
  in Neo4j Browser.
- **Obsidian export:** one note per task with `[[links]]`, for a static map in Obsidian's graph view.
- A line in `board` when the dashboard runs.

## 11. The user's answers (2026-11-22)

1. Where: built into headwork, a local page served by the binary (section 2); a Neo4j or Obsidian export is later
   (section 10).
2. Time: live, plus a slider that replays the event log (section 6).
3. Nodes: leads and parts (the orchestrator node of the first design was removed on 2026-12-08); subagents and helpers; reviews and their nodes; jobs, pull requests and
   asks to the user, with the user as a node (section 3).
4. Actions: read only first, actions in a later milestone (sections 8 and 10).

## Deferred

- Several machines on one page (the store is per machine).
- Sessions outside headwork (`unmanaged` in `usage`) as nodes; they have no task and no edges beyond their subagents.
- A hosted or shared dashboard; it stays on loopback, reached from the phone over the user's tailnet (section 8b).

### Starts during a dispatch pause

While dispatch is paused, a start action (analyze, start, start now, unblock, retry, start deps, groom) answers 409
`dispatch is paused (since, by: note); headwork dispatch resume`. The page (`dash/token.js`, `headworkWrite`) asks the user to
confirm and repeats the request with the header `X-Headwork-Despite-Pause: 1`, which overrides the pause for that one task.
