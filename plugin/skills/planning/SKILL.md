---
name: planning
description: The orchestrator's sprint planning and follow-through, as in scrum. It turns a groomed wave the user said go to into running tasks that get implemented, writing each task's brief from the code, picking its flags, checking conflicts with running tasks, spawning in wave order linked to the backlog item, watching, and sending one recap per wave. Use it in the orchestrator session after the user's go on a wave that headwork:grooming produced, and when a wave's tasks merge and the next wave is due.
---

# Planning a groomed wave

`headwork:grooming` decides what is done and in which order. This skill gets that work implemented. It starts only
after the user's go on a groomed wave, from the wave table of the plan note grooming wrote in the notes folder (columns
per grooming section 4); a column planning changes after reading the code is written back to the note.
headwork's orchestrator rules own every tool call, flag table and the model ladder; this skill only orders the steps.

## 1. Per step: the brief

Read the code the step touches first: a subagent on Sonnet for anything more than a few files. Then write the brief:

- Goal: the user's words from the backlog item, quoted, and the outcome that ends the task.
- Scope: what changes, with the files and the risks the reading found (shared files, a store migration, hooks, the MCP
  surface, a deploy).
- Tests and checks that must pass, and the delivery (pull request, `Migration:` line, deploy timing where it applies).
- What not to touch: files other running or queued tasks own, user-only steps.
- A `Writes: <absolute path>` line per notes file outside the worker's folder.
- An audit, exploration, shadow review or read-only research is spawned with kind `explore`, and its `Writes:` line names its
  report under the notes folder (spawn refuses one without). The explorer asks the user which findings go on the backlog
  and adds the picks itself: do not relay them.

## 2. Per step: the flags

Confirm the step line against the code: project, slug, `model` by the ladder, `effort` (`medium` unless the step is
delicate), `review` (the item's plan sets it; pass it only to change it), `ask_close` (only when the user said "ask me before closing"), `after`, `touches` (checked against live tasks), `migration` and `scene` (a task with no item plan), and the item's id as `backlog`. Read the item's stored status first
(`backlog_list`): spawn only an item in `backlog` that was analyzed or whose plan step stands in for the analysis, never
one `blocked` (`depends`, `decision`, `event`, `paused`, `dep_paused`; a paused item is never spawned) or already `in_progress`; the spawn moves it to `in_progress` and links
the task, and the task's end finishes or blocks it. A step that covers part of one item gets an
item of its own first (`backlog_add`, then `backlog_edit` the old one), so closing each task finishes its own item.

## 3. Check before spawning

Grooming's ordering rules (its section 3), now against what actually runs on `board` and `status`: the live session
count (uncapped unless a cap key is set; `many-sessions` warns past 20), the `[gates]` line (`cpu` and
`gpu` slots held and waited for), plus any live task editing the same files. A conflict gets `after` on that task, or
the step moves a wave. Store migrations and me-sim scenes are not checked by hand: headwork holds the second start (docs/backlog.md,
section 22). An item-linked spawn takes the item's plan; pass `migration` and `scene` on the MCP `spawn` of a task with no item
plan. Use `after` only for real ordering. Order between items is an item dependency (`backlog_depend`), which holds the dependent
`blocked` `depends` and frees it by itself. An epic is not spawned by hand: the user's start (after the analysis
review) hands it to the epic runner, which starts its children in dependency order. A stage started by hand
(`spawn` with `backlog`) of an epic child takes the same integration branch and base as the runner's start, so link the
stages first (`backlog_edit` with `parent`) and order them with `backlog_depend`; never chain them with `after`.

## 4. Spawn and follow through

- Never run `backlog_analyze` or `backlog_start` on your own: ideas are analyzed first and both are the user's word. A
  wave holds only items the user already started or approved as plan steps; the user's pick of `Go wave N` in grooming's
  ask is that approval, so do not ask again before spawning.
- Analysis ready: the analyzer already asked the user at its grill (`Go`, `Park` or `Drop`) and pushed them, and
  `analysis_finish` carried out the pick: a Go item is started (its task spawned from the plan, an epic's runner once the
  analyzer closes). Only an item a forced close left in Review (blocked `decision`) waits for the user's start, re-analysis
  or later; grooming's batched ask holds that choice. Push nothing more.
- Grooming has already marked the wave's items `groomed` (the board's To Do column). If one is not, set `backlog_edit`
  `groomed: true` before the spawn. A start keeps the mark; the item then shows in In progress through its task.
- Spawn the wave's steps in plan order; a step held by `after` queues and starts by itself.
- Watch through the orchestrator rules (`status`, findings, the digest); a stuck or failed task gets the rules' retry
  or goes back to grooming. After a resume, read `## Backlog`: headwork respawns a `task_lost` item once where it can;
  spawn a "needs a respawn" one only on the user's word.
- When the wave's last task finishes or fails, send the user one recap: per step, the pull request or why it failed,
  and what the next wave starts. Update the plan note without asking: commit and push it in the notes repository. Then plan the next wave from section 1.
