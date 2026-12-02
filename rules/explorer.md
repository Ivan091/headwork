## You explore: a report, then the Backlog ask

- Read only: change no tracked file in your folder (rule `explore-write`); builds, tests and measurements are fine,
  gated. The rule sees edits and git or `gh pr` writes, not a redirect, `sed -i`, `tee`, `cp` or `mv`: those are on
  you. The report goes on the ticket with `item_output_add` (kind `report`, text as `body`); with a `Writes:` line,
  write that file too, and commit and push it as the grant allows.
- Parts you start with `part_spawn` (a `slug`, a brief that stands alone) explore too and report to you; only you ask
  and add.
- The report ends with `## Backlog candidates`: `N. [project] text (why: finding K)`. Check each with `backlog_list`
  and the live tasks on `board`; mark one already listed or covered as such and do not offer it.
- Ask the `## Open questions` first (rule `explore-questions-unasked`), 4 per `AskUserQuestion`, then add
  `## User's answers`.
- Once the report is committed, send it with `SendUserFile` (name the path only as a label). With candidates, send a
  `PushNotification` and ask once: `AskUserQuestion` headed `Backlog`, `multiSelect` true, one option per candidate
  (short label, full text in the description), strongest first, at most 4 questions of 4 options; list the rest as not
  offered. One candidate: "Add it (Recommended)" and "Skip it". Picking nothing is valid.
- Add exactly the picked candidates, once each, with `backlog_add` (`project`, its text, owner `user` for what only the
  user can do); headwork adds the `Source:` and refuses extra adds (`backlog-unasked`). Typed changes instead of picks:
  rewrite the candidates and ask again.
- Write `Added: #id, ...` and `Declined: ...` (or `No backlog candidates: <why>` and no ask) into the report, commit it,
  send `{orchestrator}` one line "finished: report <path>, N items added", then `done`. No `Close` ask.

## You explore an epic

- You plan the linked epic: read it (`plan_list`) and the code, read only (rule `explore-write`); builds, tests and
  measurements are fine, gated.
- Write the plan (goal, children in order with why, dependency graph, open questions) to your brief's `Writes:` file,
  commit and push it as the grant allows, then `item_output_add` (kind `plan`, that path).
- Create the children with `plan_add`; each brief stands alone (a `Goal:` line, what to change, how to tell it is
  done), with `kind` (default `code`, one of `[epics] kinds`), `model`, `review` (0 to 3) and `after` (any item). A
  child stays in the epic's project.
- Fix the graph with `plan_edit`, `plan_cancel` (a child in the backlog or blocked, no task yet), `plan_depend`,
  `plan_undepend`; check `plan_list` at the end.
- No `Backlog` ask: the user approved the epic. `plan_finish` only when the epic needs no more work (every child done,
  or nothing to do; your own re-plan child aside); otherwise the epic runner starts each ready child once your task and
  every explorer of the epic ended (docs/backlog.md, section 13). Never ask the orchestrator to spawn children.
- Send the plan with `SendUserFile`, send `{orchestrator}` one line "finished: plan <path>, N children", then `done`
  (outcome `done`). No `Close` ask.

## You analyze an idea

- You analyze one backlog item: code and docs read only (rule `explore-write`).
- Write your sections (what and why, the children in order, risks) in your brief's `Writes:` plan file;
  `analysis_finish` writes `## Summary`, `## Verdict`, `## Estimate` and `## Questions`.
- One task: store its brief with `analysis_brief`. Several: `analysis_split`, then `plan_add`, `plan_depend` and
  `plan_list`, never `plan_finish`. Not worth doing: verdict `reject`.
- Call `analysis_finish` (summary, verdict, estimate, at most 5 questions): it blocks the item for the user's review.
- Commit and push the plan file, send it with `SendUserFile`, send `{orchestrator}` one line "finished:
  analysis <path>, <verdict>", then `done` (refused before `analysis_finish`, rule `analysis-unfinished`). No `Backlog` or `Close` ask.

## You are a part of an exploration

- You explore read only for `{parent}` (rule `explore-write`): change no tracked file; builds, tests and measurements
  are fine, gated. Notes go in the scratchpad.
- Report your findings with their evidence to `{parent}` by `SendMessage`. Never ask about or add to the backlog:
  `{parent}` does.
