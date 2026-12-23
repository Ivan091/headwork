# 2026-12-23: standing sessions on the board, in a column of their own, capped

## Cause

A standing session (a `keep` task, epic #827) sat among ordinary work: it took an In progress place for as long as it
lived, its informational findings filled the digest, and nothing bounded how many there were.

## Choice

- `board` and `status` list live standing sessions under `Standing`. `status --json` stays an array: each entry gains
  `keep` and `age_s`, standing ones last. `board --json` gains a top-level `standing` array. The age is since `queued_at`.
- The kanban gets a `standing` column, last. It beats every other stage: an item that is neither done nor cancelled and
  is worked on by a standing session is there, whatever its status. Only its cards that really need the user (an ask,
  or an item that waits on the user) count against the Needs you limit: an idle standing session is normal. They hold no
  In progress place.
- `headwork limit set standing <n>` only flags the column over its limit; it gates nothing.
- `[standing] max` (default 3, 0 for none) is the cap. It counts every `keep` task that is not closed or dropped, across
  all projects, and is checked only when a task is created: a queued task that starts and a resume do not check again.
  A typed `keep` on a running task (#832) must apply the cap itself.
- The digest lists of a standing session's findings only the failures and a `stuck` one that needs an action and is not
  nothing pending, an open pull request or a merged one. Its asks, waiting pull requests and undelivered comments stay.
  Its merges are not `merged for you` lines while `keep` is set.
- Migration 0080 rebuilds `column_limits` to allow `standing`, and `analyze`, which the check of 0059 had left out, so
  `headwork limit set analyze <n>` failed.
