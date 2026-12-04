# One code table for unplanned flags (2026-12-04)

Backlog #367 (#223 C1, B9 of #441). The grill (`S:/Code/notes/ideas/223-no-orchestrator-grill.md`, decisions 3 and 4)
and the config audit (`S:/Code/notes/ideas/headwork-config-simplification.md`, section 8) asked for one pure table that
supplies every flag a plan or a spawn leaves out.

- `core::flags::defaults(kind, review, &TableFacts)` (`crates/core/src/flags/table.rs`) returns model, effort, review,
  close and merge. `ops::flags::table_facts` reads the facts from the config: the kind's configured model, the project's
  allowed models, main-only kinds, `done_check` kinds, merge policy, `strict_guarded` and the allowed asks.
- Rows: review is the plan's, else 1, and none for `explore`, `silent`, `review` and main-only kinds. Model is the kind's
  configured one, else Opus for `explore` and level 3 where the project allows Opus, else `[models] default`; Haiku only
  when configured. Effort is high at level 3, else none, so the session's own settings apply (medium unless the user's
  Claude settings say otherwise). We chose this over always passing `medium`: an explicit medium would override the
  user's Claude settings for every task. Close is `silent` for `explore`, `silent` and `review`, else `auto-when-clean`.
  Merge is `auto` at level 1 or 2 when `check_merge` passes and the kind is not a `done_check` kind, else `ask`. Level 3
  never gets `auto` from the table.
- `close` and `effort` join `merge` as plan fields: migration 0047 (`backlog_items.close`, `backlog_items.effort`),
  `ItemPlan`, `plan_add`, `plan_edit` and `analysis_brief`. `backlog edit` takes `--model`, `--review`, `--merge`,
  `--close` and `--effort`, so the user can set any planned flag on a ticket.
- Users of the table: every start from a plan (`planned_request`: `backlog start`, the epic runner, respawns), the analyzer
  spawn (`backlog analyze`), the reviewer lead spawn, and the unnamed merge mode, model and effort of a plain spawn. A
  respawn keeps the old task's model and merge mode over the table, as it did before.
- A plain spawn (`spawn`, `part_spawn`, CLI `spawn`) still plans no review unless `review` is given. The spawn surface
  changes in B10 (#452), which removes `decided_by`, `reason`, the close and review tables in the rules, and more.
- The analyzer names `review` and, only when it differs from the table, `model`. It leaves close, merge and effort to the
  table unless the item says otherwise (`rules/explorer.md`).
- `MergeFacts` moved from `ops::flags` to `core::flags` and gained `done_check`. It replaces the fixed `default_merge: Ask`,
  so `planned_merge` and `unnamed_mode` fall back to the table and no longer fall back to `ask`.
