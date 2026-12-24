# 2026-12-17: The tick types one line into a quiet session, then pushes once

Superseded by `2026-12-24-one-tick-stage-for-quiet-workers.md`.

Item #814, part 2 of the plan for #811 (workers sit quiet in a not-done state until the user types). Part 1 (#813,
`2026-12-17-stop-gate-three-ways-out.md`) tightened the Stop gate. It cannot catch a turn that dies with no `Stop` hook,
a stop the `MAX_BLOCKS` cap lets through, or a task in review whose worker waits for a word that nobody gives. The tick is
the backstop, and until now it only watched.

## What changed

- **`TickStage::Nudge` acts.** The per-cause nudge (a merged pull request, a failing or conflicting pull request, a
  finished review, an ended job, a merged dependency) types its line into the idle prompt and logs `nudge`. The
  `would-nudge` event and the "(would nudge)" notice are gone; the stage cannot be in shadow mode any more.
- **`StuckLadder` is split.** The ladder no longer has a nudge rung. Its restart and Opus retry stay in shadow mode for a
  week (`would-ladder`), as the plan says. The nudge moved to its own stage so that its clock is the session's quiet time,
  not the age of a `stuck` finding (which starts only after `stuck_after_min`, 30 min, and would have made the line come
  after 35 min or more). `Rung::Nudge` stays in the enum so old `ladder` events still read.
- **A new stage `quiet_nudge` (`TickStage::QuietNudge`, acts, slow cadence)** follows `ladder::quiet_step`:
  - After 20 quiet minutes (`QUIET_NUDGE_S`, the session's last hook event) the tick types one line and Enter and logs
    `quiet-nudge`: "headwork: you stopped with nothing running and no ask open: carry on, ask with AskUserQuestion, or call
    done." For a task with an open pull request it is "...: merge it (merge auto) or ask Review." A conflicting or failing
    pull request gets the cause's own line.
  - The line is typed only when `idle_prompt` holds, the session has no waiting mark (`session-waiting`, the Notification
    hook's permission or idle-dialog flag), and the cause is one that `ladder::climbs`: `nothing-pending`,
    `pr-checks-failing`, `pr-conflicting`, and now `pr-open`. An open ask, a running job, a live wait or shell, a live part
    and a review under way are other causes and are never nudged. Parts and `keep` tasks are skipped.
  - `pr-open` climbs when the checks are passing, pending or unread (failing is its own cause), no `headwork wait` or ask
    holds the session, and the merge mode is `auto` or `ask` (the only two there are). It never restarts: `restarts_on`
    keeps the restart rungs to the other three causes.
  - If the session is still quiet 20 minutes after the line (`QUIET_PUSH_S`) the user gets one push through
    `notify_finding(FindingId::Stuck, ...)`, naming the task and the last non-empty line of the screen, and `quiet-push` is
    logged. A line belongs to the current stall only while the session has done nothing since it (the line is itself a
    prompt, so the clock may differ from its age by up to 2 min: `SAME_STALL_SLACK_S`); a session that worked on and went
    quiet again gets a new line and a new push.
- **`headwork usage --stalls [--since 7d]`** lists the quiet gaps of 30 minutes or more of worker sessions on code, review,
  explore and plain tasks: each gap with the task's state when it began, what let the stop through and what ended it, and a
  summary per cause. Gaps with an ask open, a live `headwork wait`, a running job, or background work with no notification
  yet are left out. `core::stalls` holds the classification (user present within 300 s, then an ask answered in the turn,
  then `report blocked/done`, then `merged`, then `in_review`), `Store::stall_traces` the facts.

## What was not reproduced

The plan's table (36 gaps, 63 h for 12-10 to 12-17) was made by a query that is not recorded, so it is not reproduced.
After the review fixes, on the same store, `usage --stalls --since 2026-12-10` finds 39 gaps and 74.5 h (the window now
runs to 12-17 evening): user_present 19 (37.2 h), in_review 11 (24.7 h), asked-answered 6 (7.1 h), report 2 (4.6 h),
merged 1 (0.9 h). The ranking and the size of the user_present and in_review leaks match the plan; the plan's 9
asked-answered gaps against 6 here come from a gap definition it does not record. The classification now follows the Stop
gate's facts: a turn starts at the last user or cross-session prompt (lines headwork typed are no turn), an
`AskUserQuestion` counts as asked, a report stored on the ticket counts as reported, background work with an id holds a gap
from its start to the notification, stop or session end that ends it, and a monitor event ends nothing. #815 compares like
with like by re-running this command.

## Left for the measurement (#815)

Whether restart and the Opus retry should act, whether 20 + 20 minutes is the right pair, and whether the `pr-open` line
is noisy for tasks that merge themselves (merge `auto` reviews that are still running are not `pr-open` stalls, they are
`review-running`).
