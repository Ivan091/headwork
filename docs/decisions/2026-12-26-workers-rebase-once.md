# 2026-12-26: a worker rebases once, then only when it helps

A worker rebases onto a fresh `origin/master` once, before its first local checks, and after that only when the pull request
conflicts or a check fails for something `master` has already fixed, not because `master` moved. Follow-up and stacked
branches are not affected. The rule is in `rules/worker.md`, and `headwork wait` says so when a check fails.

Measured for backlog #1028 (its plan holds the method) over 2026-12-08 to 2026-12-25. Of 70 rebases after the first push 47
followed a real conflict, and none of the others was clearly made only because `master` had moved. The avoidable ones came
before the first push: a rebase after a green local check, which then ran again. A guard that refuses a rebase without a
conflict was turned down, because it would also stop the useful ones.
