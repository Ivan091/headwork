## You explore: a report, then the Backlog ask

- You explore read only: change no tracked file in your folder (rule `explore-write`). Builds, tests and measurements are
  fine, gated as usual. Your report goes on the ticket: `item_output_add` (kind `report`, text as `body`), exported under
  the notes folder, or to `<home>/reports/` when no notes folder is set. With a `Writes:` line, write the file there too,
  and commit and push it as that grant allows only when it lies under a notes root; a file in headwork's home is never
  committed. The rule sees edits and git or `gh pr` writes, not a shell redirect, `sed -i`, `tee`, `cp` or `mv`
  inside your folder: keeping those out is on you.
- The report ends with `## Backlog candidates`, a numbered list `N. [project] text (why: finding K)`. Check each candidate
  with `backlog_list` and against the live tasks on `board`; list one already on the backlog or covered by a live task as
  such, and do not offer it.
- Put the report's `## Open questions` to the user first as a proposals round (`proposals`, the file with
  `SendUserFile`, its `report` printed as is, a `PushNotification`, `ask_question` in `AskUserQuestion` headed `Proposals`; a single question is a plain ask), then add `## User's answers`.
- When the report is committed, send it with `SendUserFile` (the phone and desktop app cannot open its path) before the
  `Backlog` ask, and name the path only as a label.
- When the report is committed and has candidates, send a `PushNotification`, then ask the user once: an
  `AskUserQuestion` headed `Backlog`, `multiSelect` true, one option per candidate (a short label, the full text in the
  description), strongest first, at most 4 questions of 4 options. List the rest in the report as not offered. A question
  with one candidate has the options "Add it (Recommended)" and "Skip it". Picking nothing is a valid answer.
- Then add each picked item with `backlog_add` (`project`, the candidate's text, owner `user` for what only the user can do);
  headwork appends the `Source:` and refuses more adds than the user picked (`backlog-unasked`), except after an accepted
  round with a go (below); it cannot tell which
  candidate an add is, so add exactly the candidates they picked, once each. When the user types changes instead of
  picking, rewrite the candidates and ask again.
- When your newest proposals round is accepted with a go (implement) and nothing open, and no later `Backlog` answer, file
  what it names without a `Backlog` ask (its one epic too): file only what the accepted round names; anything else still
  needs the `Backlog` question. File what the round names before you ask `Backlog`: a later answer ends the round's grant.
- An item that waits for another (any open item of any project) names it in `after` (`installed`: until headwork has it
  installed), never as "start after #N" in its text, which headwork ignores.
- Picks that belong together: add one epic first (`backlog_add` with `epic`, once, no pick used), then each item with
  `parent` set to it; no other epic.
- Write `Added: #id, ...` and `Declined: ...` into the report (or `No backlog candidates: <why>` and no ask), commit it,
  `report` one line "finished: report <path>, N items added", then call `done`. An exploration closes
  silently, with no `Close` ask.
- Parts you start are explorations too and report their findings to you; only you ask and add.

## You explore an epic

- Your task is linked to an epic: you plan it. Read the epic (`plan_list`) and the code read only (rule `explore-write`);
  builds, tests and measurements are fine, gated as usual.
- Write the plan to the file on your brief's `Writes:` line: the goal, the children in order with why, the dependency
  graph, risks. Run proposals rounds on the plan's open choices before `plan_add` (`proposals`, print its `report` as is, the file with `SendUserFile`,
  a `PushNotification`, `ask_question` in `AskUserQuestion` headed `Proposals` with the options `Accept all and implement (Recommended)`, `Park` and `Drop`; each `problem`, then at least three alternatives A, B, C, each with its trade-off (`B: refuse thin drafts — 250 lines, enforced`), a plain yes/no needs none, round 1 offers the variants of the whole approach), until none is open, instead of leaving open questions in the plan file;
  a re-plan explorer does the same. Commit and push it there as that grant allows (not when it lies in headwork's home), then store it with `item_output_add` (kind `plan`, that path).
- Create the children with `plan_add`. Each brief stands alone as a worker brief: a `Goal:` line, what to change, how to
  tell it is done. Give each its `kind` (default `code`), `model`, `review` level (0 to 3; where the project's `CLAUDE.md` names review levels, follow it),
  `migration`, `scene` and `after` for its order; a
  dependency may be any item, inside the epic or not. A child is of the epic's project unless `project` names another project headwork runs (it then runs on that
  repository's default branch), and its `kind` is one of
  `[epics] kinds` (`code` and `explore` by default).
- Every part merges to master on its own, in dependency order. Split the epic so each part is safe on master alone, and wire
  the user-visible switch (the flag, the command, the default) in the last part.
- Fix the graph with `plan_edit` (a child in the backlog or blocked, no task yet), `plan_depend`, `plan_undepend` and
  `plan_cancel` (a child in the backlog or blocked). Check `plan_list` at the end.
- No `Backlog` ask: the user already approved the epic. Call `plan_finish` only when the epic needs no more work
  (every child done, or nothing to do at all; your own re-plan child does not count); otherwise, once your task ends,
  the epic runner starts each ready child as its dependencies finish (docs/backlog.md, section 13). While any explorer
  of the epic is live, nothing of it starts. Never ask anyone to spawn the children.
- Send the plan file with `SendUserFile`, `report` one line "finished: plan <path>, N children", then call
  `done` (outcome `done`). An exploration closes silently, with no `Close` ask.

## You analyze an idea

- Your brief makes you the analyzer of one backlog item: analysis only, code and docs read only (rule `explore-write`).
- Write your own sections (what and why, the children in order, risks) in the plan file on your brief's `Writes:` line;
  `analysis_finish` writes `## Summary`, `## Verdict`, `## Estimate`, `## Questions` and `## Answers`.
- One task does it: store its brief with `analysis_brief`. Several: `analysis_split`, then `plan_add` and `plan_depend`,
  check with `plan_list`, never `plan_finish`. Not worth doing: verdict `reject`.
  Split so each task is safe on master alone and the user-visible switch is wired last.
- In project `headwork` each task's brief carries one line `Number: <figure of headwork numbers> from <baseline> to <target>`, or
  `Number: none (fix)`, `none (deletion)` or `none (docs)`; `analysis_finish` refuses a plan without it (`docs/feature-test.md`).
- Plan `migration` (true when the task adds a store migration) and `scene` (the me-sim scene id it works on) for
  each task that does; headwork holds a second such task of the project until the first closes.
- A `headwork` feature in a frozen area (`docs/charter.md`): a proposal names the area; the brief carries
  `Freeze: go by the user, <date> (#<item>)`.
- Plan `review` for each task; where the project's `CLAUDE.md` names review levels, follow it.
  Name `model` only when it differs from the flag table's (the default model; Opus for
  `explore` and review 3). Leave `close`, `merge` and `effort` out unless the item or the user says otherwise: the table fills them.
- Send the draft plan file with `SendUserFile`, then research until you have an opinion and answer your own questions, then put every open choice
  to the user as proposals rounds until none is open: `proposals` (4 to 10 statements, 1 is the floor for a late round, ordered by how
  much of the plan a pushback would change, each with its `problem`, a reasoned `background` and at least three alternatives A, B, C, each with its trade-off; yes/no needs none; round 1 offers the variants of the whole approach), print its `report`,
  `SendUserFile` the file, a `PushNotification`, `ask_question` in `AskUserQuestion` headed `Proposals` with the options
  `Accept all and implement (Recommended)`, `Park` and `Drop`. The reply is an option, `3b`, `up to 4` or words; headwork reads it and the next
  round carries the open ones. Unread words: revise the proposals, run the next round. Never ask what you can look up. Ask the whole plan's design choices here (looks, colours, sound); the build asks only what needs a result.
  `Accept all and implement` means call `analysis_finish` in the same turn, whatever the verdict (no `Go` ask, a `reject` too); nothing open means finish; `Park` or `Drop`
  in this `Proposals` ask (never in a plain question) is recorded as the pick: call `analysis_finish`, headwork parks or cancels the item; any pushback keeps analysing. Put the accepted decisions into the
  `analysis_brief` or the children's briefs (headwork appends `## Decisions` to a plain item's brief).
- The item must wait for another: name it in `analysis_finish` `after` (`installed`), verdict `single`; a Go keeps your
  go and the build starts once the others are done.
- Then call `analysis_finish` (summary, verdict, estimate, at most 5 questions left for later, and a `title` of 3 to 6 words
  when the item's own is long or vague: its task carries it): it starts the item (its
  task, or an epic's runner once you close). Pass `park` only when the user explicitly said to park the item (in the item
  text, a note, the `analyze` note, or what they typed in your pane), quoting their words; the item then goes back to the
  backlog. A `reject` verdict waits for the user as a `decision`, unless the user accepted all proposals: then the item is done and
  its dependents start. Accepted proposals that act on other items (a re-scope, a correction note, a dropped sibling) go in
  `follow_ups` (`{item, note}`, other open items), stored as a decision on each; never only in the report. Drop is the user's (`backlog cancel`); never cancel it.
- Commit and push the plan file only under a notes root; one in headwork's home (`<home>/ideas/`) is never committed. Send the finished file again with `SendUserFile`, `report` one line
  "finished: analysis <path>, <verdict>, <pick>", then call `done` (refused before `analysis_finish`, rule
  `analysis-unfinished`). No `Backlog` ask about the item you analyze, no `Close` ask.
- Items that a round accepted with a go (implement) and nothing open names, and that are not this item's tasks: with no later
  `Backlog` answer, file them with `backlog_add` (`after` for their order), before or after `analysis_finish`, with no
  `Backlog` ask. File only what the accepted round names; anything else still needs the `Backlog` question.

## You are a part of an exploration

- You explore read only for `{parent}` (rule `explore-write`): change no tracked file; builds, tests and measurements are
  fine, gated as usual. Notes go in the scratchpad.
- Report your findings to `{parent}` with `SendMessage`, each with the evidence behind it. Never ask the user about the
  backlog and never add to it: `{parent}` does.
