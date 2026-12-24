# Installed waits read the task history (2026-12-24, #1005)

An `installed` edge never ended: the tick found the dependency's merge through `backlog_items.task_id`, which is cleared when the
merged task closes. The user's choices at the analysis:

- The merged pull requests come from `item_tasks` each time the tick checks. Keeping the link on done items was rejected:
  other code relies on a done item having no task.
- Every merged pull request of the item in the headwork repository must be in the installed commit; others are ignored. The
  commits stay in `backlog_deps.merge_commit`, one per line, so there is no store migration.
- A done item that stays done (the unlink) keeps its install marks.
- A done dependency with no merged pull request keeps its dependents blocked and tells the user once; host and git failures
  stay a finding without a notice.
- An `installed` edge on an epic is refused when it is set.

The notice is sent only when the finding is new, not passed to `Run::standing`, which would tell it again every
`retell_after_h` hours. It goes through `tell_user`, so it is held while the host does not answer.
