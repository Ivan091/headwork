# Quiet workers

A worker whose turn ended with nothing to wake it sits at its prompt until somebody types. The Stop gate
(`docs/headwork-guard-rules.md`) refuses most such stops. The tick stage `quiet` (`ops/tick/quiet.rs`) deals with the rest from
one table, `crates/core/src/quiet.rs`: a cause, whether the worker can act on it (`act`) or something will wake it (`wait`), when
the one line is typed, when the user is told, and the line. A test fails when the table below differs from the code.

| Cause | Group | Told | Line |
|---|---|---|---|
| nothing-pending | act | line 20 min, push 40 min, again 6 h; never for a keep task; no line for a part | you stopped with nothing running and no ask open: carry on, ask with AskUserQuestion, or call done |
| next-cycle | act | line 20 min, push 40 min, again 6 h | start the next cycle of your loop: pick one change and call loop_cycle with action start |
| cycle-open | act | line 20 min, push 40 min, again 6 h | cycle {n} of your loop is still open: carry on, and call loop_cycle with action end when it is over |
| pr-open | act | line 20 min, push 40 min, again 6 h; never for a keep task; no line for a part | merge auto: you stopped with nothing running and no ask open: PR #{n} is open, so once no review is open run headwork wait --checks {n} --merge in the background, or the project's deliver script<br>merge ask: you stopped with nothing running and no ask open: PR #{n} is open, so wait for headwork wait --checks {n} in the background, then ask with the Merge header |
| pr-conflicting | act | line 20 min, push 40 min, again 6 h | PR #{n} conflicts with its base: rebase onto the default branch (git fetch, git rebase) and push with --force-with-lease |
| pr-checks-failing | act | line 20 min, push 40 min, again 6 h | PR #{n} has failing checks: read them with gh pr checks, fix and push |
| pr-merged | act | line 20 min, push 40 min, again 6 h | PR #{n} merged: report and call done<br>keep task: PR #{n} merged: store its report, write a recap and wait |
| review-never-started | act | line 20 min, push 40 min, again 6 h | review {id} was requested and never started: start it with review_start, or ask the user to end it (headwork review end {id} --note why) |
| review-findings | act | line 20 min, push 40 min, again 6 h; waits while a live part works | your reviewer waits on your answers to review {id}: fix or dispute the findings, then call review_resolve |
| review-finished | act | line 20 min, push 40 min, again 6 h; waits while a live part works | review {id} finished: read its result, then report and call done<br>keep task: review {id} finished: read its result and carry on |
| review-failed | act | line 20 min, push 40 min, again 6 h; waits while a live part works | review {id} failed and was cancelled: request a new review with review_start, or report without one |
| job-ended | act | line 20 min, push 40 min, again 6 h | job {id} ended ({how}): read its log with job_status and carry on |
| dependency-merged | act | line 20 min, push 40 min, again 6 h | {name} merged: rebase onto the default branch (git fetch, git rebase) and push with --force-with-lease |
| dependency-pr | act | line 20 min, push 40 min, again 6 h | you wait on the pull request of {name}: run headwork wait --task {name} --merged in the background, or call item_block with reason event and then done with outcome partial |
| part-quiet | act | line 20 min, push 40 min, again 6 h | {part} |
| open-ask | wait | not here | none |
| own-job | wait | not here | none |
| background-wait | wait | push 6 h, again 6 h | none |
| live-part | wait | push 6 h, again 6 h | none |
| review-running | wait | push 6 h, again 6 h | none |
| reviewer-waits | wait | push 6 h, again 6 h | none |

The cause is the first that holds, in the order of `StuckCause::of`. Its place in the In progress limit is freed at the 40
minutes of the push, in `working`, `in_review` and `merged`, when the worker can act and nothing runs; the next hook call takes it
back. A `keep` task gives up its place only while nothing but gated jobs runs. Nothing restarts a quiet session or fails its task.

## A stall

- **It begins** at the session's last hook event and is on record from 20 quiet minutes on, as the open `stuck` finding
  `stuck:<session>`: `stall` in its detail holds since when, whether the worker waits, when the line was typed and when the user
  was told. The board and the digest list the finding with its cause and next action.
- **It ends** when the session really moves: a prompt that is not one of headwork's own lines, a counted tool (`tool-used`), or
  the first tool call after the stall was recorded (the `PreToolUse` hook logs that one as `tool-pre`). An answer in text alone, a
  `rules-injected` event or a changed screen does not end it. Tools with no hook (`Read`, `Grep`, MCP tools) do not either.
- **A wait that ends** after 20 minutes or more starts a new clock with a new line and a new push. A shorter one, such as a
  shell that ran for a moment, changes nothing.
- **A stall found late** (first seen after more than 30 quiet minutes: the tick was off, the machine slept, a `keep` task got a
  cause to act on) counts as 20 minutes old, so the line still comes before the push.
- **A running turn** is no stall: a screen without the idle prompt that changed since the last look, or was not looked at yet, is
  left for the next look. A dialog, a draft and a frozen turn look the same twice.

## The line and the push

- The line goes only into the empty idle prompt (`watch::idle_prompt`) of a `working` or `in_review` task, or of a `merged` loop
  whose next or open cycle waits, with no ask open and no `session-waiting` mark. The store is read again right before typing; anything that changed since the look stops the line. It
  counts as typed even when Enter then fails, which is a `tick-error` (`quiet-line:<session>`); a pane that refuses the text is
  tried again. A session with no pane or one that cannot be read gets no line, but the push. The event is `nudge` (older builds also wrote `quiet-nudge`).
- The push names the task, the cause and the next action, and is logged as `quiet-push`. It goes out whatever `[notify] push`
  says. While the host cannot be run no session with a pane is judged and a push that falls due goes out once it runs again; a
  push the host does not take is not repeated before the next one is due.
- A `merged` task and one that hangs in `closing` get the push and no line, except the two loop lines of a `merged` loop. A
  `closing` task keeps its place.
- A loop that was not released never gets the `pr-merged` line: its merged pull requests end cycles, not the task.

## The times beside it

| What | When | Where |
|---|---|---|
| The Stop gate refuses a stop whose cause is in the `act` group, with that cause's line; a `wait` cause (a review result too while a part will wake the lead), a live `headwork wait`, an open ask or `done` lets it through; keep tasks and review parts are exempt | at once, 3 times a turn at most | `docs/headwork-guard-rules.md` |
| Reminder of an open ask | every 120 min | tick stage `asks` |
| A merged task is closed | 10 min after the merge, quiet as long | tick stage `merged_grace` |
| A task that reported `done` is closed | after 10 quiet min | tick stage `reported_done` |
| A merged task is still open (`merged-idle`) | after 60 min | tick stage `merged_idle` |
| A part counts as quiet and will not wake its lead | after 20 min | `ops/wake.rs` |
| A session with only gated jobs gives up its place | after 30 quiet min, 60 in `in_review` | `free_gated_slot` |
| `headwork usage --stalls` lists a gap | from 30 min | `core/src/stalls.rs` |
