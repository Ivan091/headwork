# 2026-12-09: One merge flow for every task

Backlog #527. The user: everything merges without them unless they say otherwise; review 1, 2, 3 or none must not
matter. `merge: auto` is now the default at every review level (0 to 3) and for every kind. Only these wait for the user:
their explicit `merge ask` (typed in the tab, or a plan or spawn naming `ask`), a project with `merge = "human"`, and the
project's `done_check` kinds (the me-sim video, which keeps the user's Good on the render).

This supersedes `2026-12-03-merge-auto-level-3.md` and `2026-12-08-review-3-merges-unasked.md`. Decided at the grill:

- A pull request that deletes files merges by itself: the guard rule `merge-auto-deletes` is retired (its id still parses in
  `[hooks] enforce_rules` and in old events; nothing produces it, and the `gh pr diff` read is gone).
- A task with allowed user-only commands merges by itself: `MergeRefusal::AllowAsks` is gone. The `Allow` ask still guards
  the command itself.
- Level 0 merges by itself, vetted by the required CI gate; `NoReview`, `LevelThree` and `strict_guarded` are gone, and
  `no review` or `review N` in the tab no longer flips an `auto` task to `ask`.
- `check_merge` refuses `auto` only for `MergePolicy::Human`; `default_merge` gives `auto` unless the kind is a `done_check`
  kind or the policy is human.
- A respawn keeps the replaced task's merge mode only when the user chose it (a `flags-set` event with `decided_by` user,
  store `merge_chosen_by_user`) or the plan names it; a defaulted `ask` is recomputed from the table.
- `merge-ask-unanswered` stays for `ask` tasks and now also sees the project's `deliver` command (`scripts/ship.sh`) run
  without `--no-merge` as a merge, so an `ask` task in me-sim or me-studio is held.
- The worker rules' `## Merge when clean` is the one flow: any planned review done with no open finding, `gh pr checks`
  green on every platform (a ship.sh project: the script's own gate), a clean merge; pending checks wait on `headwork wait
  --checks`, failing checks are fixed, conflicts are rebased and force-pushed with a lease, and only a conflict that needs a
  choice asks. The `Review` ask applies to `merge: ask` only.

Not changed: main-only kinds (no pull request), the `Allow` ask, `epic-merge-hold`, close modes and `[leads] ask_before_close`.
