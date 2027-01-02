# Leads: one workspace per task, the user talks to the lead

Status: plan of 2026-11-21; L1 (store and core), L2 (placement), L3 (MCP tools and rules) and L4 (close, tick, board) built, see `docs/history/decisions.md` (2026-11-21, leads, milestones L1 to L4); L5 tried on cmux, wmux still to do, see `docs/trials/e-leads/results.md`. It turns the "lead variant" that `docs/history/sub-roots.md` recommended (a brief
convention) into a role headwork knows, and changes who the user talks to. Research behind it: the retired `docs/cmux.md` (in history)
("Workspace groups", "Tabs in one workspace"), and the wmux notes below.

Note of 2026-12-08: this plan is design history. The orchestrator session it names was removed (`docs/decisions/2026-12-08-remove-orchestrator.md`). Read "the orchestrator" below as the user working in the console or the CLI (tasks, the queue, status, forced close, drop, park and resume), the tick (`clean`, `reap`, stalls, notices) and the notifier (what reaches the user unprompted). A lead's state reports go through `report` and the ticket; a lead proposes other work with `backlog_add`. `rules/orchestrator.md` and `{orchestrator}` no longer exist; `{parent}` names a part's lead.

## 1. The model

The user's words (2026-11-21): the user talks mostly to the lead workers, not to the main orchestrator. The orchestrator
accepts tasks and hands each to a lead. When asked, it gives status, one line per task ("task x finished
successfully"), without details, and tells the user unprompted only when a task finishes or fails. The main feedback
and prompt loop runs in the leads.

| Who | What it is | Where it runs | Talks to |
|---|---|---|---|
| orchestrator | the dispatcher: takes the user's requests, makes one task per request, answers "how are things" in one line per task | its `orchestrator` workspace | the user (briefly), leads (status only) |
| lead | one per task: the user's counterpart for that task; refines the brief with the user, splits the work, does or starts the parts, delivers the pull requests | the first tab of the task's workspace | the user (in full), its parts, the orchestrator (status) |
| part | a session the lead starts for one piece (a separate review, a long render, a second branch) | a tab in the lead's workspace | its lead; the user when it must ask |
| helper | a short-lived program a lead or part opens with `helper_tab` | a tab in the same workspace | nobody |
| subagent | an `Agent` call inside the lead or a part | the lead's process tree, no tab | its caller |
| job | a long process registered with `job_start` | no tab, under its task | nobody |

So a task is a tree of depth one: task → lead → parts. Parts do not start parts.

**What the orchestrator still owns:** making tasks (`spawn`, now always a lead), the queue and its order, the machine
caps, park and resume, `clean`, `reap`, forced close and drop of any task, tasks that
span projects, and the status answer. It no longer writes detailed briefs: the brief is the user's request as given,
plus the project. The lead turns that into a plan with the user.

**What the orchestrator stops doing:** relaying asks, reviews and reports in detail, and spawning siblings on a lead's
proposal (the lead starts its parts itself, section 5). Its rules say: when the user asks about a task, answer from
`board` in one line (`working`, `needs you in <task>`, `in review <PR>`, `finished`, `failed`) and send the user to the
lead's workspace for anything more.

**Every top-level task is a lead.** A lead that needs no parts is exactly today's worker, so small tasks cost nothing
extra. A task the orchestrator spawns gets `lead = 1`; a part gets `lead = 0` and `parent_id` = its lead.

### Where the user's loop runs

- Asks: the lead (and a part) asks with `AskUserQuestion` in its own tab, as today. The blocked state, the push
  notification and the answer stay with that tab. The orchestrator's `inbox` once listed every ask with
  "lead `<task>` needs you", never the question; the orchestrator was removed on 2026-12-08
  (`docs/decisions/2026-12-08-remove-orchestrator.md`).
- Reviews: the lead sends the file with `SendUserFile` and raises the `Merge` ask itself. Any report or notes file handed to the user goes the same way (`rules/worker.md`, `rules/explorer.md`): the phone and the desktop app over Remote Control cannot open a local path.
- Reports: a part sends its report to its lead by `SendMessage` (the worker rules name `{parent}`, the lead's address,
  instead of `{orchestrator}`). The lead sends the orchestrator only state changes: started, needs the user, in review
  (with the pull request URLs), finished, failed, each as `report` plus one short `SendMessage` line at the end.
- New work for a running task goes to its lead: the user types in the lead's tab. A new task is started with `headwork spawn` (it went to the orchestrator before 2026-12-08).

## 2. Placement: one workspace per task, sessions as tabs

The user chose tabs in one workspace over workspace groups (2026-11-21, `docs/history/decisions.md`). Each lead task gets a
workspace of its own titled with the task's shown name (`docs/decisions/2027-01-02-readable-session-names.md`). The lead opens in it full-screen, replacing the
fresh workspace's shell, as `mode = "workspaces"` does today. Every part and every helper opens as a new tab of that
workspace (`Target::Tab`), with no splits. The workspace and the lead's tab carry the task's shown name (`sessions.rc_name`: `<id> <title>` for a task with an item,
`a<id> …` for an analysis; the slug or full task name only for a task with no item); a part's tab shows only
the part (`review`), since the workspace title already names the task: `part_title`, default `{part}`, with
`{name}`, `{slug}`, `{shown}`, `{role}`, `{model}`, `{effort}` and `{title}` as in `title`. So the workspace `1176 Enforce six ready guard rules` holds the
tabs `1176 Enforce six ready guard rules`, `review`, `render`.

This placement holds for lead tasks whatever `[layout] mode` says, because a task's sessions must stay together. The
`panes` grid and `tabs` mode stay for tasks spawned with `lead = 0` (none now that leads are always on).

### The hosts

| | cmux 0.65.2 (this Mac, tried live) | wmux 2.64.3 (Windows, tried live in L5, 2026-11-22) |
|---|---|---|
| a workspace per task | `workspace.create {title, cwd, focus:false}` **[V]** | `workspace.create {title, cwd}` via `new-workspace` **[V]**: it does not take focus; with one window it opens there (several windows not tried) |
| a tab in it | `surface.create {workspace_id, initial_command, focus:false}`: lands in the workspace's pane as a new tab; the selected tab stays the same **[V]** | `agent spawn --workspace W --label L --cmd C` without `--pane`: a new tab of the workspace's pane **[V]**, and it becomes the selected tab (cmux keeps the lead's) |
| tab title | `tab.action rename` **[V]** | `rename-surface` **[V]** |
| close one tab | `surface.close {force:true}`; the other tabs stay **[V]** | `close-surface`; the other tabs stay, the next one is selected **[V]** |
| workspace closes | with its last surface, or `workspace.close` **[V]** | `close-workspace` **[V in use]** |
| groups of workspaces | yes: `workspace.group.*` (section in the retired `docs/cmux.md`) **[V]** | none: no group type or method in the source **[source]** |

So the tab plan works the same on both hosts with the trait as it is. wmux has windows (`window.create`, `list`,
`focus`) but no way to put a workspace into one over the socket, and `set_indicator` gives a workspace a coloured pill;
neither is needed.

### Hazards found

- cmux `surface.create` with a `workspace_id` that does not exist does not fail: it opens the surface in the **caller's**
  workspace (tried by accident, then closed). The cmux adapter must compare the `workspace_id` it gets back with the one
  it asked for, close the surface and fail when they differ. This matters already today, not only for leads.
- One tab shows at a time. A part that asks in a background tab is seen through its notification and its cmux sidebar
  status (`set-status headwork-<surface>`, shown on the workspace row) or the wmux blocked state on its surface. The
  lead is also told (section 6), so it can say "the review part waits for you in its tab".
- A user who drags a part's tab elsewhere (cmux `move-surface`, wmux drag) moves it out of the workspace. headwork never
  moves it back (wmux cannot); the tick only reports it.

## 3. Store: migration 0013

```sql
ALTER TABLE tasks ADD COLUMN parent_id INTEGER REFERENCES tasks(id);
ALTER TABLE tasks ADD COLUMN lead INTEGER NOT NULL DEFAULT 0;
CREATE INDEX tasks_parent ON tasks(parent_id);
```

- The group is the lead task: its parts are `tasks WHERE parent_id = lead.id`; its workspace is the lead session's
  `sessions.host_workspace`. No group table, and `sessions` (whose role `CHECK` cannot be altered) stays as it is: parts
  are `worker` sessions.
- Helpers stay out of the store, as today; they live and die with the workspace.
- Jobs already carry `task_id`; a part's jobs belong to the part.
- Existing tasks get `parent_id NULL`, `lead 0` and behave exactly as before.
- `core` gets a `TaskShape` enum (`Lead`, `Part { parent }`, `Plain`) built from the two columns, so a part with
  `lead = 1` cannot be represented.

Merging: a part and its lead follow the one merge flow (`docs/decisions/2026-12-09-one-merge-flow.md`): `merge: auto` at every review level
unless the user says `merge ask` or the project is `merge = "human"`; the lead's rules no longer
keep the ask for level 3, publishing or release work, or a pull request that deletes files.

Config, `[leads]`:

```toml
[leads]
part_title = "{part}"   # a part's tab title
ask_before_close = true # a lead asks the user (an ask headed `Close`) before its task closes
```

With `ask_before_close` on (the default), a lead's `done` and the tick's merged-grace close are refused
(`lead-close-unasked`) until the user answered the lead's `AskUserQuestion` headed `Close` with an option starting
`Close`; the hook records that answer as a `close-go` event. "Keep it open" is no go. The lead's rules carry the
section "Ask before you close" only while the setting is on. A user's drop and the orchestrator's close are not held.
Set it to `false` to let leads close themselves again.
A task's `close` mode picks how the setting applies. `confirm` always asks, as above. `auto-when-clean` (the default for
every kind) asks only when the task is not clean: a lead whose pull request is merged (the gate passed), or that has no
recorded pull request still open (none, or only ones merged or closed unmerged) and has sent a message to some session, whose newest review is done or cancelled (or none was
planned), with no waiting ask, running job, live part or open review,
and no `keep` flag, closes with `done` (or the tick's merged-grace close) without a `Close` ask, logs `auto-closed`, and
the digest says `merged for you <task>: <pull requests> - <outcome>` for a day. Any other lead is refused with `lead-close-unasked`
and asks as with `confirm`; a `Close` ask the user answered "Keep it open" is logged as `close-kept` and also makes the task unclean until a go. A planned review whose flow failed to load leaves that task unclean; a planned review that never started on a merged task does not. `ask_before_close = false` turns the whole gate, auto-close included, off. The user switches a lead's mode by typing `silent`, `confirm` or `auto` in its tab. Its rules carry "Close when clean" in place of "Ask before you close". `silent` never asks.
A merged task still open after `merged_idle_min` (60) minutes raises the standing finding `merged-idle`, which names
why the close did not run and shows in the digest at once.
A task of kind `silent` (`spawn --kind silent`, or `kind` in the `spawn` tool) never asks, whatever the setting says:
its close needs no go and its rules leave the section out; every other kind follows its close mode (below).

## 4. Changes by area

**TerminalHost.** No new methods. The cmux adapter checks the workspace a new surface landed in (section 2). Optional
and cmux-only, not planned: `move_surface` to put a stray tab back.

**spawn** (`ops/spawn.rs`, `ops/place.rs`). `place::workspace_title` returns the project's name for a part, the task's own
shown name for a lead. A lead opens like `workspaces` mode (replace the fresh shell); a part opens with `Target::Tab` in the
lead's recorded workspace, found by id first, then by title (the shown or the full name), and refused when the lead's workspace is gone (a part
never opens a workspace of its own). The part's worktree is made by the project's `worktree_new` like any task's.

**close** (`ops/close.rs`). A lead's `done` or close is refused while any part is live (`lead-parts-live`); a part
closes like a worker, and `place::release` closes only its tab, since the lead's tab still holds a session. The lead's
close then closes the workspace with it, and its helpers with it, as today. `close --force` by the user on a lead
first drops or force-closes its parts.

**drop.** Dropping a lead drops its live parts first (cascade); dropping a part is the lead's or the user's.

**park and resume** (`ops/park.rs`, `ops/resume.rs`). Park needs nothing new: it parks every live task. Resume opens a new session for each (the recap carries the knowledge, never the old conversation) and brings back each lead before its parts (ordered by `parent_id`, then age), so the lead's `ensure_workspace` reopens the
workspace and the parts become tabs in it again, in the order they were made. A part whose lead is not resumed (it
crashed and not yet resumed) waits for it.

**tick** (`ops/tick.rs`, `core/src/watch.rs`). New findings: `orphan-part` (a live part whose lead is closed, dropped or
failed), `stray-tab` (a part's surface outside its lead's workspace). The tick still retitles every tab. A blocked part
also gets a line in the lead's next prompt (the `UserPromptSubmit` hook already injects rules; it adds "part `<name>`
waits for the user").

**board and status.** `board` prints each lead with its parts indented under it, each with its tab. The console's and the
CLI's `board` stay machine-wide; a lead's `board` and `inbox` show only itself and its parts. A new `status` (CLI) prints one line per top-level task, rolled up from its parts: `<task>: working`, `needs you`,
`in review <PR URLs>`, `finished`, `failed`. That line is the one-line status of a task.

**clean, reap.** No change: they work per task and per worktree.

## 5. A lead starts its own parts

The lead starts parts itself, through MCP tools only (the `worker-admin` rule keeps refusing `headwork spawn` and the
rest through Bash):

| Tool | For | Limits |
|---|---|---|
| `part_spawn {slug, brief, model?, after?, migration?, scene?}` | a lead | its own project; a part waits behind its lead only for a main-only kind, an unmerged dependency or a start hold (two parts of one lead on one scene hold each other; a lead never holds its own part, a deliberate exception to the one-agent-per-scene rule: the lead hands its scene to the part and coordinates instead of editing it); the model within `[models] allowed` (Fable still needs the user); `after` names another part of the same lead |
| `part_drop {name}` | a lead | its own parts |
| `board`, `inbox` | a lead | itself and its parts |
| `backlog_list`, `backlog_add` | a lead or a part | `backlog_add` is a proposal: a plain agent item in the backlog that the analysis runner picks up, which may wait for others (`after`, `installed`) (`docs/decisions/2026-12-20-proposals-go-to-analysis.md`) |

**Slots.** Sessions are not capped (`docs/decisions/2026-11-26-no-part-limit.md`; the cap keys are retired, `docs/decisions/2026-12-03-remove-dead-config-keys.md`), so a part takes a slot like every task and waits only for a main-only kind, a dependency or a start hold (another live task of the project on its scene or with a planned store migration, `docs/backlog.md`, section 22). A part that does not
fit waits in the queue right behind its lead's `queue_rank`, ahead of tasks queued later, so a started task finishes
before new tasks start. The lead holds its own slot while it waits for its parts.

**Names.** A part's slug is `<lead-slug>-<part>` (`lead-groups-plan-review`), so its task name, worktree and branch show
whose it is, and the live-name uniqueness check stays as it is. Its tab shows only `<part>` (section 2); its address
(`-n` name, `SendMessage` target) is its shown name: `r<id> <title>` for the first review part, `<id> <part>: <title>` for
any other, and the slug or full task name only when the lead has no item.

**Rules and grants.**

- `rules/lead.md` (new, added to a lead's worker rules): you are the user's counterpart for this task; confirm scope
  with the user (a proposals round, unless the brief settles it), start parts with `part_spawn`, take your parts' reports, report only state changes,
  close only after every part has closed.
- `rules/worker.md` gets `{parent}`: a part's report goes to its lead; a lead's and a plain worker's to the ticket (`report`).
- `rules/orchestrator.md`: "Briefing a lead" becomes "Dispatching": the brief is the user's request; status in one line;
  send the user to the lead; never relay an ask's text.
- Guard: no new scope. A lead keeps the worker scope (its worktree, its helper worktrees, which include worktrees it
  made itself with `git worktree add`: `docs/decisions/2026-11-27-self-made-worktrees.md`). A part has its own. The
  `worker-git-outside` and grant rules apply unchanged. The `stop-unfinished` rule treats a lead with a part that will
  wake it (`core::wake`) like a worker with background work: it may stop and wait for the part's message (a part is no
  wait target; a running job lets the stop through by itself, as a running review does unless a part is quiet, and with none of these the lead's own open pull request needs a live `headwork wait`:
  `docs/operations.md`, "Waiting in the background").
  Once the lead's own pull request merged, `stop-merged-not-done` (enforced) tells it to call `done`.

## 6. Messages between them

The lead's address is its shown name (`sessions.rc_name`, its `-n` name and Remote Control name): `<id> <title>`, or `a<id> <title>` for an
analysis, or the slug or full task name for a task with no item. A part's `SendMessage` to `{parent}`
reaches it like any session. The orchestrator gets: `report` rows (store) for every state change, and one `SendMessage`
line when the task finishes or fails. This is the "task x is finished successfully" line the user hears.

## 7. The user's answers (2026-11-21)

1. Status: one line per task when asked, plus one unprompted line when a task finishes or fails.
2. The lead starts its parts itself, with `part_spawn`.
3. Parts are not capped (since 2026-11-26; the cap keys are retired).
4. Every top-level task is a lead.
5. A lead's close is refused while a part runs; only the user's forced close ends the parts first.
6. Parts in another project go through a new task. Superseded since 2026-12-07: a lead proposes it with
   `backlog_add`, and the analysis runner picks it up.
7. A part's tab shows only the part (`review`), not the full task name; its session address stays the full name. Superseded
   since 2027-01-02: the address is the shown name (section 6).

## 8. Milestones (worker-days, one worker each)

| # | Milestone | Effort |
|---|---|---|
| L1 | Store and core: migration 0013, `TaskShape`, `[leads]` config, `max_parts` in `StartFacts`, queue rank behind the lead, close and drop guards with live parts, table and proptest cases | 1 |
| L2 | Placement: the lead's workspace, parts and helpers as tabs, `part_title`, `release`, resume order, retitle; fake-host tests and a live cmux test | 1 |
| L3 | MCP and rules: `part_spawn`, `part_drop`, scoped `board` and `inbox`, `lead.md`, `{parent}`, the dispatcher `orchestrator.md`, the stop rule for a waiting lead | 1.5 |
| L4 | Close, tick, board: drop cascade, `orphan-part` and `stray-tab` findings, blocked-part line to the lead, tree `board`, `status` command and tool | 1 |
| L5 | Trial: one real lead with two parts on cmux, then on wmux; results in `docs/trials/` (done: cmux 2026-11-21, wmux 2026-11-22, `docs/trials/e-leads/results.md`) | 0.5 |
| | Total | about 5 |

L1 first; L2 and L3 can run in parallel after it; L4 after both; L5 last. All five are done; both trials passed. Still open: the wmux restart check
(`docs/trials/e-leads/results.md`, "Planned: a worker survives a wmux restart") and the small trial findings. Once L3 is in, the orchestrator's
behaviour changes for every new task; the answers in section 7 settle what it does.

## Deferred

cmux workspace groups (a group per task, the lead's workspace as anchor and one workspace per part) remain possible on
the Mac: the socket API supports them fully (the retired `docs/cmux.md`). They were set aside for tabs, which work the same on both
hosts. Nested parts, cross-project parts by a lead, and per-lead GPU budgets are out of scope.
