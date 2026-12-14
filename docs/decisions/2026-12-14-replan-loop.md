# 2026-12-14: A lost re-plan blocks the epic; explorers may quote user-only commands

Date: 2026-12-14. Backlog #752 (covers #749). Amends `docs/backlog.md`, sections 13 and 15.

## Decision

- **Explore exemption.** `check_go` does not refuse a task of kind `explore` as not main-only when it has no allow-ask. An
  explorer edits nothing, writes no git or PR state, and the `user_only` guard refuses the command itself for every task, so
  quoting it is harmless. An explorer with an allow-ask stays refused, and a part's lead check stays first.
- **Plan-time refusal.** `plan_add`, `plan_edit` and `analysis_brief` run `check_go` on the planned brief, kind (default
  `code`) and the item's project with no allow-asks. The planner sees the refusal while it can still write `never run
  `x``, or drop the name. We did not read the prose for run versus mention (#749's first point): the forbid rule already
  separates them and a second reading would disagree with it. For an epic child the advice leaves out `--kind` and
  `--allow-ask`, since the runner never starts a main-only kind.
- **A lost explore child blocks the epic.** A re-plan, or planned exploration, blocked `task_lost` or `partial` is never a
  re-plan cause. `EpicStep::ReplanLost` (after hold, before the trigger) makes the runner block the epic `decision` through
  the store, logging `epic-replan-lost` (`epic`, `child`, `note`), a new event beside `epic-replan-refused` because the
  refused event means the re-plan could never start. Nothing is retried and no store state is added: unblocking the epic
  while the child stands blocks it again with the same note. A `dep_cancelled` explore child stays a cause. The store's
  `add_epic_replan` refuses while one stands, so the store and the core agree.
- **No re-plan for a user-only refusal.** Master's rule (#477) stands: a child lost to a user-only refusal is no re-plan cause; its note is recognised by the words `a user-only command`.
- **Notes.** The epic's note is `re-plan #<child> could not run: <its note>; fix its brief (backlog_edit) and unblock
  #<child>, or cancel it, then unblock #<epic>`, within 300 characters, the child's note cut first so the fix stays. A child
  lost to a user-only refusal gets `#<id>'s brief names `<pattern>`, a user-only command; edit the brief (console
  backlog_edit) to forbid ("never run `<pattern>`") or drop it, then unblock #<id>`; the whole error is still in
  `epic-runner-error`.

## Why

Epic #743 lost child #744 to a quoted release script, the re-plan quoted the same note and was refused the same way, and
re-plans #748, #750 and #751 followed until the console paused the epic. The churn cap would have stopped it at the fifth.
