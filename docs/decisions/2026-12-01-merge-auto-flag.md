# 2026-12-01: a per-task `merge` flag, `ask` by default

A task has a `merge` flag, `ask` (default) or `auto`: with `auto` the worker merges its own pull request once its review passed and the gate is green, without the `Review` ask. The default stays `ask` so nothing merges unasked unless the user's words (or the orchestrator's judged choice with a reason) say so.

`auto` is refused at spawn unless a review of level 1 or 2 is planned, because only a passed review vets the merge; level-3 work (security, concurrency, publishing, ledger) and tasks with `allow_ask` commands (publishing, uploads, releases) keep the `Review` ask. Deletion work is left to the orchestrator's judgment, since code cannot tell it. The digest line `merged for you` is derived from the existing `pr-state` events of auto tasks, so no new event exists. The column is migration 0043, after the epic-306 migrations 0040 to 0042.

The user's `merge auto` and `merge ask` apply to any task, not only a lead, and `merge auto` runs the same `check_merge` as a spawn (review level from the plan or the newest review that is not cancelled, allow-asks, the project's merge policy); a later `no review` or `review N` that the check now refuses falls back to `ask`.

The flag is enforced in prose only, deliberately: no guard reads `tasks.merge_mode`, because a merge the user asks for in words must stay possible on an `ask` task and the `Review` ask itself is prose. The preconditions (review passed, checks green) are checked by the worker. Core admission (`admit`) does not re-check merge because `resolve` is the only path that takes a merge input: the backlog, the epic runner and review spawns build their requests with `Ask`.

The digest cannot tell whether the worker or the user clicked merge: it reports the merges that happened while the task was on `auto`, from the mode `record_pr` stores in the `pr-state` event.
