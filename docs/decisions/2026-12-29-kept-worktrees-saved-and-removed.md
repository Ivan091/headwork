# 2026-12-29: headwork saves and removes the worktrees it kept

Extends `2026-12-03-tick-decides-worktree-keep-delete.md`: what `settle_worktree` and a close decide is unchanged, but
`kept` is no longer the end. Nothing tried a kept folder again and nothing cleared its `worktree-refused` finding (#1087:
24 folders, 19 findings). One function, `ops/kept.rs::settle`, now settles a kept worktree of a closed task, a task's own or
a helper, for the tick stage `kept_worktrees` (once a day per folder) and for `headwork clean` (at once). There is no ask.
The user accepted this in the item's proposals:

- **Clean, merged or not:** the commit checked out, not the recorded branch, is tagged `backup/<slug>`, the tag is read
  back, and plain `git worktree remove` runs instead of the project's script. The branch stays.
- **Uncommitted files:** saved as a commit on top of that one under the local tag `backup/<slug>-work`, never pushed, up to
  100 MB. The folder goes only if a second look finds the same trees.
- **Forgotten by git:** deleted only when no file differs from or is missing in a commit of its backup tags or its branch,
  other than what that commit's own `.gitignore` files ignore.
- **Anything uncertain stays**, with a finding that names the reason and up to ten files, and one notification.

Choices taken while building it:

- Looks and saves use an index of their own, filled from what is staged. That finds files hidden by `assume-unchanged`, and
  staged content the folder no longer has, which gets a commit of its own below the last one.
- The saved commit carries the date of its parent, so a save whose removal failed gives the same commit and tag the next
  day instead of a new one.
- On Windows a worktree that git lists stays when it holds a junction to a folder outside it: `git worktree remove` (git
  2.45.2) follows a junction and empties what it leads to. A forgotten folder is deleted by headwork, which does not.
- A worktree with a submodule, another repository or another worktree inside it stays, ignored or not. Only repositories
  below a folder named `target` or `node_modules` do not count: build output, such as the template repositories of
  headwork's own tests, which most of the forgotten folders hold.
- A worktree whose older `worktree` ask was answered `Keep` stays: that was the user's word on this folder.
- A missing folder is recorded removed only when the folder above it is there and git has no lock on it, so a disk that is
  not connected does not count as a removal.
- The stage runs before `closing`, so a finding `settle_worktree` raises is not swept in the same pass, and the folder is
  first tried in the next one. One pass starts tries for 60 s at most; the rest follow in the next pass.
- The branch is never deleted, not even one that has landed; git's own `branch -d` does that.
