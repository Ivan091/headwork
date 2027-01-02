# 2027-01-02: reviewer-write narrowed and enforced

Backlog #1178 (#856, proposals round 1, point 7A), accepted by the user on 2027-01-02. The rule moves from `Log` to `Enforce`.

Refused in the review worktree: `git commit`, `git push`, tag and branch writes (a `git fetch` with a destination and
`update-ref` included) and every other git write, `apply` included, but `fetch`, `restore`, `reset`, `init` and a
`checkout` or `switch --detach` that leaves no branch checked out, since a later `reset` would rewrite that branch; a
`checkout` of a bare name is read as a branch, so detach it with `--detach`. `gh pr`
writes and `headwork wait --merge`; a file edit outside the temp folder. Any git command runs in a repository under the
temp folder. A folder the guard cannot tell passes, as in `explore-write`. The review node prompts now allow a gated
build or test to settle a finding. Builds and tests are no longer the rule's: a heavy one is rewritten into the cpu gate like a worker's.

Evidence: 5 would-denies since 2026-12-01, all harmless: two test repositories under the temp folder,
`cargo fmt --all --check`, `cargo nextest --version`, one `git checkout --detach FETCH_HEAD`.
