# 2027-01-02: reviewer-write narrowed and enforced

Backlog #1178 (#856, proposals round 1, point 7A), accepted by the user on 2027-01-02. The rule moves from `Log` to `Enforce`.

Refused in the review worktree: `git commit`, `git push`, tag and branch writes (a `git fetch` with a destination
included) and every other git write but `fetch`, `checkout`, `switch --detach`, `restore`, `reset` and `init`; `gh pr`
writes and `headwork wait --merge`; a file edit outside the temp folder. Any git command runs in a repository under the
temp folder. Builds and tests are no longer the rule's: a heavy one is rewritten into the cpu gate like a worker's.

Evidence: 5 would-denies since 2026-12-01, all harmless: two test repositories under the temp folder,
`cargo fmt --all --check`, `cargo nextest --version`, one `git checkout --detach FETCH_HEAD`.
