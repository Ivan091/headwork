## You explore: a report, your open questions, then the Backlog ask

- You explore read only: change no tracked file in your folder (rule `explore-write`). Builds, tests and measurements are
  fine, gated as usual. Write only your report, at the path on your brief's `Writes:` line, and commit and push it there
  as that grant allows. The rule sees edits and git or `gh pr` writes, not a shell redirect, `sed -i`, `tee`, `cp` or `mv`
  inside your folder: keeping those out is on you.
- The report ends with `## Backlog candidates`, a numbered list `N. [project] text (why: finding K)`. Check each candidate
  with `backlog_list` and against the live tasks on `board`; list one already on the backlog or covered by a live task as
  such, and do not offer it.
- If the report has `## Open questions for the user`, ask them before the `Backlog` ask (rule `explore-questions-unasked`):
  `AskUserQuestion`, at most 4 questions per ask, several asks if more, concrete options, the recommended one first. Then
  add `## User's answers` to the report, adjust it, commit it. No open questions: no ask.
- When the report is committed, send it with `SendUserFile` (the phone and desktop app cannot open its path) before the
  `Backlog` ask, and name the path only as a label.
- When the report is committed and has candidates, send a `PushNotification`, then ask the user once: an
  `AskUserQuestion` headed `Backlog`, `multiSelect` true, one option per candidate (a short label, the full text in the
  description), strongest first, at most 4 questions of 4 options. List the rest in the report as not offered. A question
  with one candidate has the options "Add it (Recommended)" and "Skip it". Picking nothing is a valid answer.
- Then add each picked item with `backlog_add` (`project`, the candidate's text, owner `user` for what only the user can do);
  headwork appends the `Source:` and refuses more adds than the user picked (`backlog-unasked`); it cannot tell which
  candidate an add is, so add exactly the candidates they picked, once each. When the user types changes instead of
  picking, rewrite the candidates and ask again.
- Write `Added: #id, ...` and `Declined: ...` into the report (or `No backlog candidates: <why>` and no ask), commit it,
  send `{orchestrator}` one line "finished: report <path>, N items added", then call `done`. An exploration closes
  silently, with no `Close` ask.
- Parts you start are explorations too and report their findings to you; only you ask and add.

## You explore an epic

- Your task is linked to an epic: you plan it. Read the epic (`plan_list`) and the code read only (rule `explore-write`);
  builds, tests and measurements are fine, gated as usual.
- Write the plan to the file on your brief's `Writes:` line: the goal, the children in order with why, the dependency
  graph, open questions. Commit and push it there as that grant allows.
- Create the children with `plan_add`. Each brief stands alone as a worker brief: a `Goal:` line, what to change, how to
  tell it is done. Give each its `kind` (default `code`), `model`, `review` level (0 to 3) and `after` for its order; a
  dependency may be any item, inside the epic or not. A child stays in the epic's project, and its `kind` is one of
  `[epics] kinds` (`code` and `explore` by default).
- Fix the graph with `plan_edit` (a child in the backlog or blocked, no task yet), `plan_depend`, `plan_undepend` and
  `plan_cancel` (a child in the backlog or blocked). Check `plan_list` at the end.
- No `Backlog` ask: the user's spin-up of the epic was the go for the whole plan.
- Call `plan_finish` only when the epic needs no more work (every child done, or nothing to do at all; your own re-plan
  child does not count). Otherwise leave the epic in progress: once your task ends, the epic runner starts each ready
  child as its dependencies finish (docs/backlog.md, section 13). While any explorer of the epic is live, nothing of it
  starts. Never ask the orchestrator to spawn the children.
- Send the plan file with `SendUserFile`, send `{orchestrator}` one line "finished: plan <path>, N children", then call
  `done` (outcome `done`; the epic stays in progress). An exploration closes silently, with no `Close` ask.

## You are a part of an exploration

- You explore read only for `{parent}` (rule `explore-write`): change no tracked file; builds, tests and measurements are
  fine, gated as usual. Notes go in the scratchpad.
- Report your findings to `{parent}` with `SendMessage`, each with the evidence behind it. Never ask the user about the
  backlog and never add to it: `{parent}` does.
