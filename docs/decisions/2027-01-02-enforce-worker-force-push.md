# 2027-01-02: worker-force-push narrowed and enforced

Backlog #1177 (#856, proposals round 1, point 4, alternative A), accepted by the user on 2027-01-02.
`worker-force-push` moves from `Log` to `Enforce`. What it refuses is listed in `docs/headwork-guard-rules.md`.

Evidence: 41 would-deny events since 2026-12-01, the full commands of 34 recovered from transcripts. Two were real,
`git push -f origin integrate-epic-490` on the task's own branch (2026-12-06). The others were lease pushes refused for a
`$(...)` elsewhere on the line, lease pushes right after `git rebase --continue` where the branch read before the line was
`HEAD`, lease pushes to a second branch or to a pull request the task was sent to finish, and one throwaway line with
`git -c` in a shell function.

Choices:

- A lease may rewrite any branch but a default one, another task's included; the user accepted that. A tag is no branch and
  stays refused when written as `refs/tags/...` or `tag <name>`. The store's task
  branch is no longer read.
- The worker's git rules read the line a second time with every `$(...)`, backtick pair and `<(...)` left inside its word.
  The plain reading cuts a command at an unquoted `$(`, which would hide a target such as
  `--force-with-lease=b:$(git rev-parse x) origin master`. Other rules keep the plain reading. A `cd` inside a
  substitution moves only the commands of that substitution.
- A plain `$NAME` in a target word is refused like `${NAME}`: it could name the default branch.
- `heads/<branch>` is read as `<branch>` and `@` as `HEAD`, so neither spells around the default branch.

Known limits:

- a function body is read as commands, and the guard cannot tell whether the line ever calls it, so `git -c` or an alias
  inside one is still refused; quoted text such as a `printf` argument is no command;
- the shell splits an unquoted substitution into words, so one in the expected commit of a lease could add a refspec; the
  guard does not see that;
- `git rebase --continue` counts whether or not it succeeds. The branch it returns to is read from the rebase state of the
  session's checkout; when that cannot be read (a reftable repository, a rebase of a detached `HEAD`) the branch stays
  unknown and a push with no refspec or `HEAD` is refused. Another checkout, a helper worktree included, has no known
  branch unless the line switches there, so its lease push names the branch;
- a tag named bare (`git push --force-with-lease origin v1`) cannot be told from a branch.
