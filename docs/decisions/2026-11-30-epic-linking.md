# 2026-11-30: stages are linked to their epic and run on its integration branch, even when started by hand

Backlog #322, from `notes/ideas/310-feature-branches-for-all.md`. The epic integration branch (2026-11-29) never ran: every
item had `parent_id` NULL, so `epic_branches` and `task_bases` stayed empty.

1. **`backlog edit --parent`.** `BacklogEdit.parent` (`Some(Some(epic))`, `Some(None)` to leave) is guarded by `check_parent`,
   the guard of `backlog add --parent`, plus: not its own epic, and no re-parent while the item's task has a `task_bases`
   row. The new child is held by the epic's integration child as an added one is.
2. **`tasks.epic_id` stays an explorer's marker.** The brief said to keep it in line; a part's task has none (a live task
   with `epic_id` holds its epic as the explorer), so a re-parent moves `epic_id` only where it names the epic the item
   leaves, and a hand-started part is spawned with `epic: None`, as the runner spawns it.
3. **Hand start.** `spawn_linked` computes the plan from the runner's own pieces (`hand_plan`, `hand_start`:
   `becomes_integration`, `ensure_epic_branch`, `part_start`, `branch_section`) after the move check, so a refused start
   makes no branch. The brief file the user gave is copied with the section appended; the original is not changed. A spawn
   that already carries a base (a respawn) keeps it.
4. **Early start by hand** uses `early_ready`, so the rules are the runner's; the link move is then headwork's
   `MoveVia::EarlyStart`. Any other open dependency leaves the existing refusal.
5. **`--after` within an integration epic** is refused with a hint to use `backlog depend`.
6. Not done: the sync of the epic branch with the default branch for a child with a dependency outside its epic (the
   runner's `sync_epic_branch`); a hand start leaves it to the runner.
7. **Review round 1.** Leaving an epic, or moving to another, releases the old epic's integration child (the dependency
   `join` added is removed); the integration and migration children cannot leave. A hand start takes a base only for an
   epic in progress, a kind and project the runner would start, and not in the main checkout; the integration child gets
   the runner's own review level (`set_integration_review`). A branch made before a spawn that then fails stays, as after
   a failed runner start: a retry reuses it. An item that already has a task counts as a started part, so linking it into
   an epic without a branch leaves the epic a legacy one (no branch), as designed for epics whose parts began before
   branches existed.
