# 2026-11-30: a stage merge into an epic branch waits for green checks

In the first real epic run, pull request #165 merged into the epic branch with both CI gates red and #164 with Windows red:
GitHub's `gate required` ruleset covers `master` only, so nothing stopped a stage merge. The merge hold (`epic-merge-hold`)
now also reads the pull request's checks, for parts and the integration child alike.

- The hook reads the checks when it sees a `gh pr merge` (the pull request argument, or the current branch's pull request
  without one), never on other `gh` commands, so a lookup costs one `gh pr checks` call per merge attempt and the facts stay
  fresh. The core only classifies what the hook read (`MergeChecks`: not read, unknown, read).
- A failing check holds and says to fix and push, then wait with `gh pr checks --watch`; a running one holds with the same
  advice.
- No checks at all means no hold only for a project without CI: the hook looks for `*.yml` or `*.yaml` in `.github/workflows` of
  the task's checkout (the nearest folder up from the command's directory with a `.git`), and when there are workflows and no
  check has reported yet, the merge is held with "wait for CI" (`MergeChecks::Read { expects_ci }`). Right after a push CI has
  not registered its runs, and an empty list would let `gh pr merge` through before any check exists. A project without
  workflows would otherwise never merge.
- A check list that cannot be read holds: letting the merge through on a failed lookup would bring back the red merges, and
  the worker can retry once `gh` answers.
- The part's brief says to wait for the checks before merging.
- Extending the `gate required` ruleset to `epic-*` branches is a repository setting for the user, not done here.
