# 2026-12-03: a lease push may rewrite the branch checked out in the task's own folder

Superseded in part on 2027-01-02 (`2027-01-02-enforce-worker-force-push.md`): a lease may rewrite any branch but a default
one, and the store's task branch no longer counts.

Pull request #201 made this change and was reverted with the rest of 2026-12-02 (#206); this re-lands only the lease part
(backlog #395). `shadow-report --since 14d` showed four would-deny of `worker-force-push`, all `--force-with-lease` to the
branch checked out in the task's own worktree, by tasks that open several pull requests from one worktree.

`worker-force-push` allows a lease to the branch the store records for the task (`Scope::task_branch`) and also to the
branch checked out in the task's folder, never to a default branch or a detached `HEAD`; a branch that is neither is
refused. The shape of an accepted lease and the refusal of a plain force, `+refspec` and wide pushes are unchanged
(`docs/decisions/2026-11-25-force-with-lease.md`). `worker-git-outside` keeps the push inside the task's own folder.
Adding the rule to `[hooks] enforce_rules` lives in the user config repository and is the orchestrator's change.
