# A `stuck` finding holds until the session moves (2026-11-30)

Superseded by `2026-12-24-one-tick-stage-for-quiet-workers.md`.

Backlog #297, from `notes/stuck-agents-analysis-2026-11-30.md` (P2): 95 `stuck` findings in 8 days were 45 episodes.

- The sweep cleared a finding whenever one tick did not re-report it. A `rules-injected` event resets the idle clock and
  a changed screen (a timer, a `Monitor` line) makes the look a sample again, so the finding cleared and the next look
  raised it again with a new notice.
- Chosen: on a look that does not show the session stuck, keep its open `stuck` finding while the session has run no
  `prompt` and no `tool-used` event since the finding was raised and no tool is in flight. The hold sits in the per-session
  loop (`hold_stuck`) and raises the finding again through `report_stuck`, so it is re-told on schedule, updated by a new
  cause, and given up when the session would free its idle slot or its task leaves the states the check covers.
- Rejected: needing two changed looks before clearing. It only widens the window; a timer that changes every look still
  clears a finding it should not, and it adds a counter to store. The hold needs no new state: one query over the
  finding's `first_at` and the session's events.
- A finding of another cause for the same session replaces the held one, so a cause that changes is still a new notice.
- An ended session clears the finding as before.
- No store migration.
- Limit: `tool-used` is written only for the tracked tools and background starts, not for every Bash, Read or Edit, so a
  session that resumes in the same turn without a new prompt keeps its finding held until it asks, ends or idles out of
  the check. `tool-pre` is not counted. The cost is a notice that stays open a little long, not a lost one.
