# 2027-01-02: explore-write narrowed and enforced

Backlog #1178 (#856, proposals round 1, point 6A), accepted by the user on 2027-01-02. The rule moves from `Log` to `Enforce`.

Refused: `git commit` and `git push` outside the paths the brief grants, the own worktree included; `gh pr create`,
`merge`, `edit`, `close`, `comment`, `review` and `headwork wait --merge`; a file edit a worker could not make. Every
other git command in the own worktree, and every one in a repository under the temp folder (the scratchpad's included),
is allowed. Git changes in other folders are `worker-git-outside`'s.

A folder the guard cannot tell passes, as the brief says: a name holding an unread variable or substitution, and any
folder after `cd -` or `popd`. `--git-dir` and `--work-tree` are not such a case: they name the repository, so they are
judged by the folders they name. A `cd` that may not reach the command (a pipeline, another subshell) lifts nothing.

Evidence: 35 would-denies since 2026-12-01. Harmless: fast-forwards, detached checkouts and restores in the own worktree,
throwaway repositories, a cloned third-party repository, two memory files. Real: two explorers on 2026-12-16 wrote
decision documents, pushed them and merged their own pull requests (about 12 hits); commit, push and `gh pr` stay
refused. In between: a scratch example file and experiments that changed a source file and restored it, now allowed.
