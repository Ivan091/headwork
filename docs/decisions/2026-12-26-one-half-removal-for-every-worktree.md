# 2026-12-26: every built-in worktree removal finishes a half-done one, checked before and after

PR 690 finished a half-done `git worktree remove` for a task's own worktree only
(`docs/decisions/2026-12-26-half-removed-worktrees.md`). Helper worktrees, `headwork clean`, a review's checkout and the
fallback after a failed remove script run the same command, so the finishing now lives in one place,
`adapters/src/worktree.rs` (backlog #1042).

headwork deletes the rest of the folder only when git listed the worktree just before the call and no longer lists it after
the failure, whether git exited with a failure or was ended at its timeout (the user's choice at review 461: PR 690
already finished a timed-out removal). Looking only after the failure is unsafe: two refusals look the same, and git checked no files in either.

- A worktree of another repository is refused ("is not a working tree") and is not listed afterwards, because it never was.
- A worktree whose `.git` file is missing is refused ("validation failed"), and the `git worktree prune` before the listing
  then forgets it.

Either folder may hold unsaved work. The exit code (255 for a stopped deletion, 128 for a refusal) is not used either: git
does not promise it. The price is a `git worktree prune` and a `git worktree list` before each removal, and again after a
failed one.

A helper worktree that stays held longer than the retries (about 1.5 s) is left, logged and recorded `kept`, with no later retry and no hold
on the close. Turned down by the user: fixing only the two places the item named, a stored retry for helpers, and holding
the close.
