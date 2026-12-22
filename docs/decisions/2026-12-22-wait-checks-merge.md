# 2026-12-22: one command waits for the checks and merges

## Cause

From 2026-12-08 to 12-22 sessions ran `gh pr checks --watch` 690 times, mostly in the foreground, where the 16 minute
checks outlive the 10 minute tool limit, and `headwork wait --checks` 106 times. The merge guard looks only when a
command starts, so a one-line wait-and-merge misses a comment that arrives during the wait (epic #946, item #948).

## Choice

`headwork wait --checks <N|URL> --merge` waits in the existing loop and merges under the task's merge rules, read at the
start and again just before the merge. The cases are in `docs/operations.md`, "Waiting and merging".

- No check registered: the repository's `actions/workflows` listing decides, counting only files under
  `.github/workflows/`. It reads the same for a missing folder and an empty one, where the contents API answers 404 for
  both "no folder" and "no access". A pull request that adds the first workflow of a repository may merge before GitHub
  has registered it.
- `gh` says only "the base branch policy prohibits the merge" for a blocked pull request; it is read as a check still to
  come unless the pull request waits on a review. Refusals that last 30 minutes end the wait with GitHub's text.
- A set of checks that has all passed must stay the same for a minute before the merge: a job that needs another
  registers only once that one ended, and without a required check GitHub would let the merge through before it.
- A moved base branch is tried again, and a `gh pr merge` that got no answer counts as a failed look, not a refusal.
- Unanswered comments stop the merge in both merge modes, also after a `Merge` answer.
- The task is `HEADWORK_TASK`, else the session row's, so clearing the variable does not drop the rules.
- A line that names `HEADWORK_HOME` may not run it, sandbox home or not.
- PowerShell lines are not covered by the merge rules, for `gh pr merge` as before; the command itself still applies them.

## Numbers

The feature number is micros per merged item: from 5 050 000 (project `headwork`, week 2026-W51) to 4 900 000. It moves
by more than that between weeks, so read it with the direct count: runs of `gh pr checks --watch` in two weeks, counted
30 days after the merge, from 690 to under 35.
