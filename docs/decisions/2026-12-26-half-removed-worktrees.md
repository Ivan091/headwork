# 2026-12-26: headwork finishes a worktree removal git left halfway

`git worktree remove` stops at the first file it cannot delete and forgets the worktree anyway, so the folder keeps most of
its tree and the task stayed `closing` (backlog #1040). Git has by then approved the removal (without `--force` it found no
changed or untracked file), so headwork deletes the rest, now or on a later tick. The stored error text marks such a removal, with no migration.

Before a later try it reads the files: if one changed after the last try, or the times cannot be read, nothing is deleted
and the folder is left to the user. `removal_last_at` of a half-done removal is when the try began, in whole seconds, so
what was saved while git or headwork was deleting counts as changed; a file copied in with an old date is missed.

A folder git does not list and headwork may not delete is marked `kept` with the usual finding, and the task closes. A
folder holding only a `.git` file counts as empty only when the link's target is gone, so a live worktree of another
repository stays.

Turned down by the user: probing with a rename before asking git, comparing the leftovers with the branch, and deleting
only a folder that holds nothing but `.git`.
