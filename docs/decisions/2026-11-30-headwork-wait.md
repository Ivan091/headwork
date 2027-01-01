# 2026-11-30: `headwork wait` and the `stop-wait-unwatched` rule

- Leads that end a turn waiting on CI, a merge, a review or a job were never woken (stuck-agents analysis, item P4). A
  `headwork wait` run with `run_in_background` wakes the session when its target settles; the Stop rule
  `stop-wait-unwatched` makes a stop without one a deny, starting in shadow like every new rule.
- No migration: a wait writes `wait-started` and `wait-ended` events, and `Store::live_wait_records` reads the starts
  with no later end of the same pid. The binary judges each by the recorded pid identity (image and start time), so a
  killed wait, which writes no end, stops counting once its pid is gone or reused.
- Strict: only a live `headwork wait` excuses the stop. Other background work, a report or a registered job no longer do
  when the task has an open pull request, a running review or a running job; a working task with a running job used to
  stop freely and now needs `headwork wait --job`. Any live wait still excuses `stop-unfinished`.
- Target-matched: the rule computes every target of the task (each open recorded pull request, the open review it
  leads while running or rechecking, the running job) and denies for the first, in that order, that no live wait names.
  A wait records its target structured (kind, number, URL) beside the arguments; a wait matches a pull request by URL
  only (a bare number resolves in the wait's folder, which may be another repository), a review by `--review`, a job by `--job`, and `--task` matches none. A wait on the job no longer excuses
  an unwatched open pull request.
- `--pr` and `--checks` take a number or a URL. The guard remembers only the recorded pull request, and a number is read
  in the repository of the current folder, so a wait could watch another repository's pull request; the deny therefore
  names the URL form. The deny names `--checks <url>` first because the worker usually merges its own pull request
  after CI, and `--pr <url> --merged` for a merge by someone else.
- A wait that sees its pull request merged or closed updates the recorded state, so the guard does not demand a wait
  for a pull request the tick has not yet seen merge.
- Failed looks (`gh` or store read errors) are retried; the wait gives up with exit 2 only when they have lasted 15
  minutes without a success between (or the timeout, while they last), replacing the earlier three failures in a row,
  which a minutes-long `gh` outage would trip. A recorded pull request state that does not read is "cannot tell", not
  open.
- A wait that cannot be registered (task or session missing or unknown, or the event write failing) warns on stderr and
  runs on; a failed `wait-ended` keeps the real exit code.
- A lead's live part is not a wait target: the part's message wakes the lead.
- `--checks` exits 0 when the checks settled, passed or failed, and says which on stdout; the lead reads the line. No
  check reported yet keeps waiting, and a pull request merged or closed first ends it (merged 0, closed 2).
  Failed checks exit 4 since 2027-01-01 (`2027-01-01-wait-checks-exit-4.md`).
- Reviewer leads (kind `review`) are left out; their own `review-unfinished` rule governs them.
