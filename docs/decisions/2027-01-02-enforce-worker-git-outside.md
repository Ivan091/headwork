# 2027-01-02: worker-git-outside enforced

Backlog #1178 (#856, proposals round 1, point 5A), accepted by the user on 2027-01-02. The rule moves from `Log` to `Enforce`.

- `git init` and `git clone` make a new repository and no longer count as a change of the folder they start in.
- Deleting a branch from the main checkout stays refused; the refusal says to run it from the own worktree, which shares
  the branches.

Evidence, every would-deny since 2026-12-01: 9 hits. 4 real (2026-12-19, writes in the Claude config repository and in
another task's worktree), 2 deletions of own backup branches from the main checkout, 2 `git init` under temp folders,
1 path in an unread shell variable, which stays refused.

Known limit, unchanged by this step: `git fetch`, `update-ref` and `apply` are not among the git writes the rule reads, so
a `git -C <main checkout> fetch origin a:b` passes. The brief keeps the rule as it is beyond `init` and `clone`.
