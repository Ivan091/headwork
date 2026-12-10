Superseded by `2026-12-10-drop-epic-integration-branches.md`.

# 2026-11-29: the epic integration branch, start before review

Backlog item #276, the user's idea. The data in `S:/Code/notes/productivity-bottlenecks-2026-11-29.md`, section 5: of the
time a dependent waits on its predecessor, review and disputes take 40%, CI and merge 2%. So the gain is in starting a
dependent before its predecessor's review is over, not in running CI less often. The behaviour is described in
`docs/backlog.md`, section 16. A task outside an epic, and an epic in a project that cannot take it (below), behaves as
before; `tasks.depends_on` stays the order of ad-hoc tasks.

1. **Which epics.** `[epics] integration` (default `true`) turns it on. It applies to an epic whose project creates its
   worktrees with the built-in command, or with a `worktree_new` template that uses the new variable `{base}` (the ref a
   new branch starts from); any other project runs its epics as before, so a template that cannot start a branch from a
   given ref never gets a part on the wrong base. The epic is an integration epic from its first start of a child that
   is not `explore` on: that start creates the epic branch. It stays one when the key is turned off later, so its parts
   keep targeting the epic branch. An epic that started a part before it had a branch (one already running when this
   arrived) keeps running as before.

2. **The epic branch.** One branch per epic, `epic-<id>-<first words>` (`core::backlog::epic_branch_name`), created by
   the runner from `origin/<default branch>` after a fetch and pushed to `origin`. Migration 0035 records it in
   `epic_branches` (epic, project, branch, the integration child, the child that holds the epic's store migration).
   Nothing is ever committed on it directly: it moves only by merged part pull requests. The guard's default-branch
   rules do not cover it, and the master ruleset does not either.

3. **A part's branch.** A part (a child that is not `explore`) is a task as before, its branch its slug. It starts from
   its *base*, recorded in `task_bases` (migration 0035): the epic branch, or the branch of the one dependency it starts
   on early (point 4). The worktree is created from `origin/<base>` after a fetch. Its pull request targets the epic
   branch (`gh pr create --base <epic branch>`), which its brief's `## Branch` section says, so a part's merge moves the
   epic branch, never master, and ships no release. headwork's merge detection is unchanged: a part's task reaches
   `merged` when its pull request merges into the epic branch, and its item is `done` then. In an integration epic
   `done` means "merged into the epic branch".

4. **When a dependent may start.** A child blocked `depends` starts early when every dependency is `done` except at most
   one, and that one is *code-done*: its task is `in_review` with an open pull request, and the task's newest
   `headwork gate run` did not fail (a task that ran none counts as passed; the worker rules require the quick gate
   before every push). It starts from that dependency's branch. With two or more dependencies not yet done it waits:
   a branch has one start point. The claim moves the child from `blocked` (`depends`) to `in_progress` as headwork, a
   guard row of its own (`MoveVia::EarlyStart`), only while the facts still hold. `explore` children and the integration
   child never start early, and neither does a child with a dependency outside its epic (it waits for its in-epic
   dependencies, then starts from the epic branch after the sync). The predecessor's review runs alongside, as planned for it.

5. **Fixes and rebases.** Review fixes land on the predecessor's own branch, as today, and reach the epic branch when it
   merges. When the dependency an early part started on becomes `done`, the tick's `epics` stage moves the part's base
   to the epic branch, logs `epic-rebase-due` and types a notice into the part's pane: rebase onto `origin/<epic
   branch>` (the predecessor's commits are then in it, with its fixes) and push with `--force-with-lease`. The notice is
   sent once per base change. A part's review diffs against its current base, so it never reviews its predecessor's
   commits as its own.

6. **Failure, cancel, blocker.** A part that started early is never stopped: it may still investigate, build and open
   its pull request. What it may not do is merge. The guard rule `epic-merge-hold` refuses `gh pr merge` in a task
   while (a) its item has a dependency that is not `done` (failed, lost, cancelled, blocked or still in review), (b) it
   adds a store migration and the epic's migration belongs to another child (point 7), or (c) it is the integration
   child and an important review finding of any task of the epic is unresolved (`open`, `fix-rejected` or `asked`), or
   another child is open, or (d) the pull request's checks are failing, running or unreadable
   (`2026-11-30-epic-stage-checks.md`; no checks at all does not hold). GitHub's `gate required` ruleset covers `master`
   only; extending it to `epic-*` branches is a repository setting for the user. The refusal names the reason. A failed or cancelled predecessor blocks its own item as today
   (`task_lost`, `dep_cancelled` on waiting dependents), which triggers the epic's re-plan; the re-plan explorer sees the
   children that started early on it in progress, held from merging, and decides whether they are rebased elsewhere or cancelled. The
   rules are in shadow mode like every guard rule until `hooks.enforce`; the tick's `epics` stage backs them with the
   standing finding `epic-merged-early` for a part merged while a dependency was not done.

7. **One store migration per epic.** The grooming rule "one migration in flight per project" stays for tasks outside
   epics. An integration epic may hold one: the project names its migrations folder (`migrations`, a project key that
   `.headwork.toml` may set; headwork's is `crates/store/migrations`), the tick records for each live part whether its
   branch adds a file there against its base, and the first part seen adding one holds the epic's migration
   (`epic_branches.migration_item`). A second part that adds one gets the finding `epic-migration-second` and the merge
   hold (point 6). The integration child renumbers that migration after the newest on master when master moved on.

8. **The single final merge.** The explorer's `plan_finish` on an integration epic does not finish it: it adds the
   integration child (kind `code`, text `Integrate epic #N into master`, depending on every open child; the epic
   branch's own brief), records it in `epic_branches`, and moves the explorer's own child to `done`. The runner starts
   it like any child once its dependencies are done. Its task branches from the epic branch, renumbers a migration that
   collides, runs the full gate, opens one pull request into the default branch, waits for the full CI and merges; its
   review is `[epics] integration_review` (default 1, 1 or 2 allowed), decided by `judged` with the reason `the epic's
   integration review`. When its item is `done`, the runner finishes the epic (`done`, note `merged into master`)
   instead of firing a "plan complete?" re-plan. One release ships at the end. Amended 2026-11-30: the integration child is
   added with the branch, at the epic's first part start, and `plan_finish` then finishes only the explorer's own child
   (`docs/decisions/2026-11-30-integration-child-from-the-start.md`).

9. **Park, resume and the runner.** `epic_branches` and `task_bases` are store rows, so a park keeps them. A respawn at
   resume and a re-plan child start from a base computed afresh (point 4). The runner's facts gain each child's
   dependencies with their code-done state and branch (`EpicChild::deps`); `epic_step` stays the one decision. An epic
   whose branch could not be created (fetch or push failed) starts nothing that pass and logs `epic-runner-error`, the
   finding of point 1 of the runner decision.

10. **Risks accepted.** Rework: a finding on a predecessor can invalidate a dependent's work; the rebase notice and the
    merge hold keep it out of the epic branch until the predecessor is done. One large release: a bad final merge breaks
    the running orchestrator; the integration review and the full CI are the guard, and `headwork update --to <tag>`
    rolls back.

11. **Amendments after review 97.** The merge hold fails closed: a store error while the epic facts are read holds
    `gh pr merge`. The integration child is never checked for migrations, is never held for the migration case, and its
    review diffs against the default branch. A second `plan_finish` while the integration child is open finishes only the
    explorer's own child, and a child added while the integration child waits in the backlog or blocked becomes its
    dependency. The migration slot is released when the holder is cancelled, lost or stops adding a migration (a done
    holder keeps it). The rebase notice is marked sent only once typed into a live pane. A dependency's code counts as
    done by its newest `check.sh` gate run only (`core::backlog::gate_passed`). A part with a done dependency outside the
    epic starts only after the runner merged `origin/<default>` into the epic branch itself (a temporary detached worktree,
    pushed never forced, `epic-branch-synced`); a merge conflict blocks the part `decision` and leaves the epic branch as it
    was. The tick's migration check ignores a file the part's branch took from the default branch.
    The tick fetches `origin` once per project through the hardened git path and reads each part's migrations and base
    from what was fetched, each step on its own with its own `tick-error` key.

12. **Amendments after review 97, round 2.** The sync is one step per epic and pass, before the starts: an error of it never
    fails the pass (`epic-runner-error` with the epic only, then the starts that needed it wait while the others start), a
    conflict blocks through the dedicated `MoveVia::EpicSync`, and its scratch worktree sits beside the main checkout; the merge
    commit has the checkout's own identity, and `headwork <headwork@headwork.invalid>` (a reserved TLD) for a name or
    email it lacks. A dependency outside the epic that sits in another epic's unmerged integration branch
    has not reached the default branch (`ChildDep::on_default`): its dependants wait, and `ChildDep::reached_default` is the one
    predicate for the sync. A part counts as started only with a linked task (now or ever). The migration slot is released for a
    cancelled or lost holder, or a done or `partial` one (its migration may have merged into the epic branch) whose epic branch adds no migration against the default branch, never on a holder's
    own `adds_migration` flag, and an unreadable default branch is an error of the migration check, not an empty set. A done child of a cancelled integration epic never reaches the default branch: its dependants are blocked
    `dep_cancelled` (the store reads it as cancelled, and a move of an epic settles its children's dependants).
