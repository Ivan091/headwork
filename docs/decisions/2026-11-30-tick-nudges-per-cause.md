# The tick nudges a quiet session once per resolvable cause (2026-11-30)

Backlog #300, from `notes/stuck-agents-analysis-2026-11-30.md` (P3), on top of #296 (the cause on the `stuck` finding)
and #297 (the finding holds until the session moves).

- Resolvable causes, each with one line from `StuckCause::nudge` in core: a review finished, a review failed, a reviewer
  waiting on the lead's answers to delivered findings, a merged pull request, a job of the task that ended while the
  session sat quiet, and the dependency's pull request that merged while the session sat quiet. The last two are new
  causes (`job-ended`, `dependency-merged`), read from `jobs.ended_at` and the dependency's `merged` transition event,
  each compared with the session's `last_event_at`. A review never started, a dependency still waited on and "nothing
  pending" get no nudge: the lead cannot act on the first two, and the third has no known next step.
- The line is typed only on the look that read the screen and found it unchanged (the `stuck` verdict), and only when
  `watch::idle_prompt` sees an empty `>` or `❯` input line with no "esc to interrupt" (mid-turn), no dialog ("enter to
  select", "esc to cancel", "do you want to", "enter to confirm") and no trust prompt. An open ask is the first cause and
  never nudges, so a session waiting on the user is left alone twice over. A held finding (no screen read) never nudges.
- One nudge per cause per episode: the words already nudged ride in the finding's detail (`StuckVerdict.nudged`), which
  is carried from tick to tick while the finding stays open and starts empty with a new finding. The nudge itself is a
  prompt, so the session moves and the episode ends; a lead that ignores it is nudged again only after it has sat quiet
  for `stuck_after_min` once more. Job-ended and dependency-merged are compared with the last hook event, so the nudge's
  own prompt retires them.
- Shadow first: without `hooks.enforce` the tick logs a `would-nudge` event (`cause`, `text`) and sends nothing, and the
  word still counts as nudged for the episode. Under `hooks.enforce` it sends the line and Enter through the host's
  `send_text` and logs `nudge`; a host error is a tick error (`nudge:<session>`) and the word is not marked, so a later
  look tries again.
- Never the orchestrator: the stuck check walks tasks only, and the nudge refuses an orchestrator address on top.
- No store migration: the memory lives in the finding's JSON detail.
