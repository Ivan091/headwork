---
name: planning
description: The orchestrator's sprint planning and follow-through, as in scrum. It turns a groomed wave the user said go to into running tasks that get implemented, writing each task's brief from the code, picking its flags, checking conflicts with running tasks, spawning in wave order linked to the backlog item, watching, and sending one recap per wave. Use it in the orchestrator session after the user's go on a wave that headwork:grooming produced, and when a wave's tasks merge and the next wave is due.
---

# Planning a groomed wave

`headwork:grooming` decides what is done and in which order. This skill gets that work implemented. It starts only
after the user's go on a groomed wave, from the step lines of the plan note grooming wrote in the notes folder.
headwork's orchestrator rules own every tool call, flag table and the model ladder; this skill only orders the steps.

## 1. Per step: the brief

Read the code the step touches first: a subagent on Sonnet for anything more than a few files. Then write the brief:

Read the code the step touches first: a subagent on Sonnet for anything more than a few files. Then fill this template
around the user's request, quoted verbatim at the top:

```
Request (verbatim): "<the user's words from the backlog item>"

## Objective
<one or two sentences: the outcome that ends the task>

## Out of scope
<files other running or queued tasks own, user-only steps, what the request does not ask for>

## Done when
<the checks that must pass, and the delivery: pull request, `Migration:` line, deploy timing>

## Output
<what the worker hands back: pull request, report on the backlog item, files named by `Writes:` lines>
```

Put what the reading found (files, shared files, a store migration, hooks, the MCP surface, a deploy) under Objective or
Done when. Never leave a section empty: write "none" instead.

- A `Writes: <absolute path>` line per notes file outside the worker's folder, under Output.
- An audit, exploration, shadow review or read-only research is spawned with kind `explore`, and its `Writes:` line names its
  report under the notes folder (spawn refuses one without). The explorer asks the user which findings go on the backlog
  and adds the picks itself: do not relay them.

## 2. Per step: the flags

Confirm the step line against the code: project, slug, `model` by the ladder, `effort` (`medium` unless the step is
delicate), `review`, `close`, `depends_on`, and the item's id as `backlog`. Read the item's stored status first
(`backlog_list`): spawn only an item in `backlog` that was analyzed or whose plan step stands in for the analysis, never
one `blocked` (`depends`, `decision`, `event`) or already `in_progress`; the spawn moves it to `in_progress` and links
the task, and the task's end finishes or blocks it. A step that covers part of one item gets an
item of its own first (`backlog_add`, then `backlog_edit` the old one), so closing each task finishes its own item.

## 3. Check before spawning

Grooming's ordering rules (its section 3), now against what actually runs on `board` and `status`: the live session
count (uncapped unless a cap key is set; `many-sessions` warns past 20), store migrations, the `[gates]` line (`cpu` and
`gpu` slots held and waited for), plus any live task editing the same files. A conflict gets `depends_on` on that task, or
the step moves a wave. Order between items is an item dependency (`backlog_depend`), which holds the dependent
`blocked` `depends` and frees it by itself. An epic is not spawned by hand: the user's start (after the analysis
review) hands it to the epic runner, which starts its children in dependency order. A stage started by hand
(`spawn` with `backlog`) of an epic child takes the same integration branch and base as the runner's start, so link the
stages first (`backlog_edit` with `parent`) and order them with `backlog_depend`; never chain them with `depends_on`.

## 4. Spawn and follow through

- Never run `backlog_analyze` or `backlog_start` on your own: ideas are analyzed first and both are the user's word. A
  wave holds only items the user already started or approved as plan steps.
- Analysis ready: when `analysis_finish` blocks an item `decision` (Review; the digest and `board` show it), send the user
  one `PushNotification` naming the item and nothing more: they start, re-analyze or postpone it.
- Spawn the wave's steps in plan order; a step held by `depends_on` queues and starts by itself.
- Watch through the orchestrator rules (`status`, findings, the digest); a stuck or failed task gets the rules' retry
  or goes back to grooming. After a resume, read `## Backlog`: headwork respawns a `task_lost` item once where it can;
  spawn a "needs a respawn" one only on the user's word.
- When the wave's last task finishes or fails, send the user one recap: per step, the pull request or why it failed,
  and what the next wave starts. Update the plan note, then plan the next wave from section 1.
