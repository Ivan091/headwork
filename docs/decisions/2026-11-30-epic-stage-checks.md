# 2026-11-30: a stage merge into an epic branch waits for green checks

In the first real epic run, pull request #165 merged into the epic branch with both CI gates red and #164 with Windows red:
GitHub's `gate required` ruleset covers `master` only, so nothing stopped a stage merge. The merge hold (`epic-merge-hold`)
now also reads the pull request's checks, for parts and the integration child alike.

- The hook reads the checks when it sees a `gh pr merge` (the pull request argument, or the current branch's pull request
  without one), never on other `gh` commands, so a lookup costs one `gh pr checks` call per merge attempt and the facts stay
  fresh. The core only classifies what the hook read (`MergeChecks`: not read, unknown, read).
- A failing check holds and says to fix and push, then wait with `gh pr checks --watch`; a running one holds with the same
  advice.
- No checks at all means no hold: a project without CI would otherwise never merge.
- A check list that cannot be read holds: letting the merge through on a failed lookup would bring back the red merges, and
  the worker can retry once `gh` answers.
- The part's brief says to wait for the checks before merging.
- Extending the `gate required` ruleset to `epic-*` branches is a repository setting for the user, not done here.
