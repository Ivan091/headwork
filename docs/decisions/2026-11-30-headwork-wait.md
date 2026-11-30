# 2026-11-30: `headwork wait` and the `stop-wait-unwatched` rule

- Leads that end a turn waiting on CI, a merge, a review or a job were never woken (stuck-agents analysis, item P4). A
  `headwork wait` run with `run_in_background` wakes the session when its target settles; the Stop rule
  `stop-wait-unwatched` makes a stop without one a deny, starting in shadow like every new rule.
- No migration: a wait writes `wait-started` and `wait-ended` events, and `Store::live_wait_records` reads the starts
  with no later end of the same pid. The binary judges each by the recorded pid identity (image and start time), so a
  killed wait, which writes no end, stops counting once its pid is gone or reused.
- Strict: only a live `headwork wait` excuses the stop. Other background work, a report or a registered job no longer do
  when the task has an open pull request, a running review or a running job; a working task with a running job used to
  stop freely and now needs `headwork wait --job`. A live wait also excuses `stop-unfinished`.
- A lead's live part is not a wait target: the part's message wakes the lead.
- `--checks` exits 0 when the checks settled, passed or failed, and says which on stdout; the lead reads the line. No
  check reported yet keeps waiting, and a pull request merged or closed first ends it (merged 0, closed 2).
- Reviewer leads (kind `review`) are left out; their own `review-unfinished` rule governs them.
