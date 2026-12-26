# 2026-12-26: the local git host of eval homes

Item #901, the second child of the evaluation suite (#899). Workers open and merge pull requests with `gh` themselves and
headwork reads them through `GitHost`, so an eval home needs both sides without GitHub. Use: `docs/operations.md`, "The local
forge".

## Choices

- **The shim is `headwork` under the name `gh`.** `eval init` copies the program to `<home>/bin/gh`. A third binary would
  have changed the release assets, and release machinery is frozen. It works only from the `bin` of an eval home.
- **Files are the truth, read live.** The head of an open pull request is the branch's tip and mergeability is asked of git
  each time; only what a merge leaves behind is written down.
- **CI runs inside the push.** A detached runner would leave processes for the hygiene check to tell apart from orphans.
  Checks are still seen as pending while the push runs; a worker never sees them pending after its push returned.
- **The base branch is protected.** Failing or pending checks refuse a merge, so "CI fails once" costs the worker a new push.
- **`gh pr merge --rebase` fast-forwards** and refuses when it cannot; it never rewrites commits.
- **Addresses end in `.invalid`**, so a stray request for one reaches no network.
- **`wait` runs over an eval home**, since workers wait for checks and merge with it.
