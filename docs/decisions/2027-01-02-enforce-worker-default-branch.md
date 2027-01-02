# 2027-01-02: worker-default-branch enforced

Backlog #1176 (#856, proposals round 1), accepted by the user on 2027-01-02. `worker-default-branch` moves from `Log` to `Enforce`.

A commit on the default branch, and a push that reaches it other than plainly, are refused.

Evidence: no would-deny since 2026-12-01. A probe showed `git switch -c x && git commit` on the default branch wrongly refused,
fixed first: the rule follows a `git switch` or `git checkout` earlier on the line and judges a commit by the folder it runs in
(`crates/core/src/guard/line_branch.rs`).

Known limits of the fix:

- the guard reads the line before it runs, so `git switch -c a; git commit` where the switch fails still counts as on `a`;
- a lone `checkout` word with a dot or ending in `/` is read as a path; any other is read as a branch, so `git checkout docs`
  counts as a switch;
- a commit in the main checkout is left to `worker-git-outside`.
