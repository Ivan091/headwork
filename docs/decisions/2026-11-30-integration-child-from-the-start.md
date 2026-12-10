Superseded by `2026-12-10-drop-epic-integration-branches.md`.

# 2026-11-30: the integration child exists from the epic's first part start, and only one integrator may run

In the first real integration epic (#310) the integration child was added only by the re-plan explorer's `plan_finish`. Meanwhile
the orchestrator spawned its own integration task by hand, not linked to the epic, which opened a pull request from the epic
branch itself; then the runner started the real integration child, which opened another. Two integrators.

1. **The child from the start.** `ensure_epic_branch` (the runner's `begin` and the hand path's `hand_start`) adds the integration
   child right after it records the branch: kind `code`, the integration brief, `[epics] integration_review`, depending on every
   open child (`Store::add_integration_child` with no explorer, in one immediate transaction, finishing no explorer child). The
   draft and plan come from one helper, `integration_spec`, shared with `plan_finish` and `integrate_now`. Children added later
   already wait on it (`hold_integration_child_for`).
2. **Epics in flight.** `ensure_epic_branch` on an existing row whose `integration_item` is empty adds the child too, at the next
   part start. The alternative, leaving such epics to `plan_finish`, keeps two paths alive for the same epic and leaves the
   hand-made integrator window open; the cost is one extra backlog child per such epic, and it is added only while the epic is in
   progress. A cancelled integration child stays recorded, so it is never re-added on its own.
3. **The end-of-plan re-plan stays.** The "plan complete?" trigger ignores the integration child while it has not started (in the
   backlog, or blocked for its dependencies), else it would never fire. The re-plan child joins the epic, so the integration child
   depends on it and waits. When that explorer finishes without adding stages, the integration child would be the only open child
   and the trigger would fire again; the trigger stays quiet while the newest child (highest id) other than the integration child
   is a done `explore` child, which is the re-plan that found the plan complete (stages it adds are newer, and a re-plan after
   them is newer again). `plan_finish` with the child present finishes only the explorer's own child, as before.
4. **Integrate now.** `integrate_epic_now` keeps an existing integration child that is open and not started (backlog, or blocked
   `depends`, no task): it does not move, the children that move drop out of its dependencies (`reparent` already does that), and
   it is the one returned (`IntegratedNow::reused`). A started or done one is refused with its id; a cancelled one is replaced.
5. **No second integrator.** The pure rule is `integration_start_hold(IntegrationStartFacts)` in core: it holds while a live task is
   on the epic branch or an open pull request has the epic branch as its head. The facts come from ops. Live tasks
   (`Store::live_tasks_on_epic`): a task not closed, dropped, failed, merged or closing whose newest worktree's branch is the
   epic branch, or which has a base recorded for the epic. The rule is deliberately simple: when the integration child is about to
   start every stage is done, so any live task with a base on the epic is suspect; a merged or closing stage task is finished and
   does not hold. The runner's hold is a skip logged once (`epic-child-skipped`, so only the first reason is recorded); the hand
   path refuses with `Refusal::guard` naming the task or the pull request.
6. **The pull request lookup.** `Env` carries no git host and threading one through every construction is not worth it, so the
   lookup uses `Gh::default().pr_for_branch(<project main checkout>, <epic branch>)` at the moment of the start, only when no task
   is live, and only a pull request in state open holds. When `gh` fails (no GitHub remote, not signed in, as in the tests) no
   pull request is assumed and the failure is named in the reason of a hold that a live task caused; with no hold it is silent.
   The cost is one `gh` call per pass while the integration child is ready, and a stranger's pull request from the epic branch
   that `gh` cannot see goes unnoticed.

No store migration.
