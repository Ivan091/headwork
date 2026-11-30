# A `stuck` finding holds until the session moves (2026-11-30)

Backlog #297, from `notes/stuck-agents-analysis-2026-11-30.md` (P2): 95 `stuck` findings in 8 days were 45 episodes.

- The sweep cleared a finding whenever one tick did not re-report it. A `rules-injected` event resets the idle clock and
  a changed screen (a timer, a `Monitor` line) makes the look a sample again, so the finding cleared and the next look
  raised it again with a new notice.
- Chosen: keep an open `stuck` finding while its session is live and has run no `prompt` and no `tool-used` event since
  the finding was raised. The tick marks such a finding as still seen before the sweep (`hold_unmoved_stuck`).
- Rejected: needing two changed looks before clearing. It only widens the window; a timer that changes every look still
  clears a finding it should not, and it adds a counter to store. The hold needs no new state: one query over the
  finding's `first_at` and the session's events.
- A finding of another cause for the same session replaces the held one, so a cause that changes is still a new notice.
- An ended session clears the finding as before.
- No store migration.
