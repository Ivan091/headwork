---
name: grooming
description: The orchestrator's backlog grooming, as in scrum. It sorts the open backlog items by their stored status, owner and dependencies, proposes drops, orders the work in waves with project, model, review level and dependencies, puts the user's decisions in one batched ask, and hands the approved waves to headwork:planning; before bed it fills the night list (independent ready items headwork starts on its own overnight). Use it in the orchestrator session when the user asks for a plan or what to do next, when the "Needs you" digest shows backlog items no task owns, or before the user goes to bed.
---

# Grooming the backlog

Grooming decides what is done and in which order; `headwork:planning` then gets each approved wave implemented.
headwork's orchestrator rules own every tool call here (flags, the model ladder, the review table, asks, `depends_on`);
this skill only orders the steps. Paths come from the machine profile: its notes folder (a repository in `[hooks]
orchestrator_repos`) holds the audits and plan notes, and its newest `plan-*.md` is the worked example.

## 0. Refine

Before anything else, run `headwork backlog refine --json`; the read is logged, and the digest's `backlog refine due`
line clears for `[backlog] refine_days` (7). The safe kinds are already applied by the tick; the rest are proposals. For
each (oldest item first), check the evidence against the code and the merged pull requests of the item's project, read
only, and drop a finding the code does not bear out. Put the rest into the one batched ask of step 5 with the other
decisions, within its four questions (group findings of one kind in one question, one option per item):

| Kind | Option | After the user's answer |
|---|---|---|
| `delivered-unlinked` | close as delivered, or keep | `backlog_done` with the evidence as note |
| `superseded-by-text`, `stale-age` | cancel, or keep (stale: or give a date) | `backlog_cancel` with the reason; `backlog_edit` with `not_before` |
| `dep-done-with-condition` | block as proposed, or keep | `backlog_block` `event` with the condition |
| `shared-source-group` | group under an epic | `backlog_add` an epic, then `backlog_edit` with `parent` on each |
| `project-mismatch` | move to the project | `backlog_edit` with `project` |
| a duplicate or a rewrite of the scope | link or rewrite | `backlog_relate`; `backlog_edit` with the new text |

Apply only what the user picked. The weekly judgement pass runs the same step as an explorer
(`refine-explorer-brief.md`, next to this file).

## 1. Read

- `backlog_list` (default: open items; `status: all` for the rest, `epic` for one epic's children), `board`, `status` and
  the "Needs you" digest.
- The newest audits and notes in the notes folder, the newest plan note, and any results the machine profile names.
  Note which items they confirm, settle or make stale.

## 2. Sort

The stored status and the owner already say who can act; read them, do not invent a class table:

| Stored fact | Meaning | Grooming does |
|---|---|---|
| `backlog`, owner agent | an idea or a ready item | analyze first (see below), then plan it into a wave |
| `backlog`, owner user (`For you`) | only the user can do it (a login, an upload, a release, a physical step) | the plan lists it for the user; never spawn it |
| `blocked` `decision` | waits for the user: an analysis to review, or a worker's or the runner's question | goes into the one batched ask |
| `blocked` `event`, or a `not_before` date | waits for a date or an event | leave it; name what it waits for |
| `blocked` `depends` or `dep_cancelled` | waits on other items | order its dependencies first; a cancelled one needs the user's choice (re-point or drop) |
| `blocked` `task_lost` or `partial` | its task ended without finishing | respawn or re-plan with the user's word |
| `in_progress` | a task or an epic runs | leave it alone |

Propose a drop for each stale item (step 0's findings first): done by other work, superseded, or no longer wanted per the notes.

### Ideas are analyzed first

An item in `backlog` that was never analyzed cannot be started: a bare `backlog_start` is refused. An analyzer
(`backlog_analyze`, an `explore` session) writes the plan and blocks the item `decision` for the user's review; the
user's start (or `backlog_later` to park it again) follows. Grooming only lists which ideas need an analysis and
proposes it; it never analyzes or starts an item on its own, which is the user's word (one ask can cover several
ideas). A task spawned with `backlog: <id>` from a plan step stands in for the analysis. Pushing the user on "analysis
ready" comes with F2 (pending).

## 3. Order in waves

Take the ready items (`backlog`, owner agent, analyzed or covered by a plan step) and the ones whose `decision` the user has answered, and order them:

- Value first: what loses published work or approvals, then what leaves the user uninformed, then the rest.
- Dependencies before dependents. Order items with `backlog_depend` or `backlog_add` with `after`: an item may have any
  number of dependencies and stays blocked `depends` until all are done. The task-level `depends_on` is still one task,
  merged, no fan-in. Group work that belongs together in an epic (`backlog_add` with `epic`, children with `parent`):
  the analyzer plans its children and the epic runner starts them as their dependencies finish, so they are not
  spawned by hand and need no wave of their own. A multi-stage feature always becomes an epic whose children carry
  `parent_id` (`backlog_add` with `parent`, or `backlog_edit` with `parent` on an item that exists): "epic #N" only in an
  item's text links nothing, so the stages would not run on the epic's integration branch. The order between the stages
  is item dependencies, never the task `depends_on` (`spawn --after` between two children of one integration epic is
  refused).
- At most one store migration in flight per project (migration numbers collide), outside an integration epic, which holds one for the whole epic (docs/backlog.md, section 16).
- Sessions are uncapped unless a cap key (`[machine] max_workers`, a project's own) is set; the tick's `many-sessions`
  finding warns past 20 live ones, so keep a wave well under that. CPU and GPU work waits on the `[gates]` slots
  (`cpu` 3, `gpu` 2; `headwork gate run`, gated jobs): builds, renders and training share a wave only as far as those
  slots go, or the extra steps sit waiting.
- A deploy only in the window its project allows (for example between scheduled runs), as its notes say.

## 4. Each step

One line per step: project, slug, scope (one sentence, the user's words where they exist), model by the ladder,
review level (default 1; 3 only for ledger, security, concurrency or schema work), close flag, `depends_on`, and the
backlog id it comes from. Planning checks these against the code before it spawns.

## 5. Ask once

One `AskUserQuestion` for all `decision` blocks (analyses to review, whether to analyze an idea) and proposed drops (up to four questions per ask; several asks only when
there are more), each question naming its item and options. The user's own items go into the plan as the user's list, not into the
ask. Send the plan with `SendUserFile` first, so the user decides with it in front of them.

## 6. After the go

- Keep the plan in the backlog: `backlog_depend` the order, `backlog_cancel` the ones the user dropped (with the
  user's reason), `backlog_add` what the reading surfaced. The status is stored: never write a class or wave label into
  an item's text to stand in for it.
- Write the plan to `plan-<date>.md` in the notes folder (classes, waves, step lines, the user's decisions) and commit
  and push it there.
- Hand wave 1 to `headwork:planning`. Groom again when the user asks, when new items pile up, or when a wave's results
  change the order.

## 7. Night fill

Before the user goes to bed (they say good night, or the evening grooming), fill the night list so the machine keeps
working while they sleep (`docs/decisions/2026-11-29-night-list.md`). headwork starts flagged items on its own once
`[night] from_hour` passes or the user runs `headwork night on`, at most `[night] max_running` at a time, in id order.

- Read the flagged items first: `backlog_list` with `night: true`. Clear the flag (`backlog_edit` with `night_ok: false`)
  on any the day made stale.
- Propose at least 3 items per active project (one with a running task or open items) that can start tonight without
  anyone: owner agent, analyzed (or in Review, whose analysis the flag approves), past `not_before`, no open dependency,
  not an epic's child (flag the epic instead), and outside any chain still waiting on a merge (an item whose dependency is
  `in_progress` or in review is not ready, and neither is the next link of that chain). Prefer items that touch different
  code, so their pull requests do not collide; keep store migrations to one per project.
- Warn in the ask when the night plan is a single chain (every proposed item depends, directly or through others, on the
  same unfinished item): one stuck review or ask then stops the whole night. Name the chain and add independent items, or
  say plainly that there are none.
- One `AskUserQuestion` headed `Night`, multiSelect, one option per proposed item (`#<id> <project>: <text>`), with the
  plan sent by `SendUserFile` first. The pick is the approval: set `night_ok: true` with `backlog_edit` on exactly the
  picked items, never on others.
- Say when night starts (the hour, or that the user may run `headwork night on` now) and that `headwork night off`
  skips one night.
