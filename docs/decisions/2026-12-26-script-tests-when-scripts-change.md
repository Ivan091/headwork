# 2026-12-26: a local check runs the script tests only when the scripts change

`scripts/check.sh` runs every `scripts/test-*.sh` in one step, all at the same time. Without `CI` it runs them only when
something under `scripts/`, `.github/` or `.githooks/` differs from the merge base with `origin/master` (else `master`):
committed, staged, unstaged and untracked files count, and so do deletions and renames out of those folders. If the merge
base or the diff cannot be read, they run. With `CI` set they always run, so the required gate covers every pull request.
The checks of the repository itself run every time.

Why: the tests of the CI helper scripts start very many small programs, which is slow under Git Bash, and they took a local
`check.sh --quick` from about 28 s to 77 s and more (backlog #1029). The cost of skipping: a break that comes only from the
local machine, such as a new version of a tool the scripts call, shows up in the next change to those folders or in a
release, not in every check.

A script test may read only `scripts/`, `.github/` and `.githooks/` from this repository. One that reads anything else
must add it to the list in `script_tests_needed`. Tests run side by side, so each takes its own temporary paths from
`mktemp` and changes no shared state.
