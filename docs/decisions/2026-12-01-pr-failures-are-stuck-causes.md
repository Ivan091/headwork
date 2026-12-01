# A conflicting or failing pull request is a stuck cause

Backlog #356, a follow-up of #346.

- `StuckCause::PrConflicting` and `StuckCause::PrChecksFailing` come from the stored `prs.mergeable` and `prs.checks_state` of the task's newest open pull request, read through `recorded_prs`. A conflict wins over failing checks.
- Both rank just before `pr-open` and after a dependency still waited on, so a task waiting on another task's pull request keeps that cause.
- Both need an action and carry a nudge line: rebase and push with `--force-with-lease` for a conflict, read `gh pr checks` and fix for failing checks.
- Pending, passing, unknown and not yet seen facts stay `pr-open`.
