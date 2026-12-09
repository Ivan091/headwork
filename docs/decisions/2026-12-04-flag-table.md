# One code table for unplanned flags (2026-12-04)

Backlog #367 (#223 C1, B9 of #441). The #223 decisions (3 and 4) and the config audit of #441 (section 8) asked for one
pure table that supplies every flag a plan or a spawn leaves out.

- `core::flags::defaults(kind, review, &TableFacts)` (`crates/core/src/flags/table.rs`) returns model, effort, review,
  close and merge. `ops::flags::table_facts` reads the facts from the config: the kind's configured model, the project's
  allowed models, main-only kinds, `done_check` kinds, merge policy, `strict_guarded` and the allowed asks.
- Rows: review is the plan's, else 1, and none for `explore`, `silent`, `review` and main-only kinds, and none where no
  review can start (`[leads]` or `[reviews]` disabled; a part was excluded too until 2026-12-06, see
  `2026-12-06-parts-planned-review.md`). Model is the
  kind's configured one, else Opus for `explore` and level 3, else `[models] default`; Haiku only when configured. A
  pick the project does not allow falls back to the default model, else the project's first allowed model. Effort is high at level 3, else none, so the session's own settings apply (medium unless the user's
  Claude settings say otherwise). We chose this over always passing `medium`: an explicit medium would override the
  user's Claude settings for every task. Close is `silent` for `explore`, `silent` and `review`, else `auto-when-clean`.
  Merge is `auto` at level 1 or 2 when `check_merge` passes, a review can start and the kind is not a `done_check`
  kind, else `ask`. Level 3 never gets `auto` from the table.
- A review the table plans records a flag decision `judged` with the reason `the flag table's default`
  (`flags::TABLE_REASON`), so the spawn event says where the level came from; a planned one keeps `planned by the epic
  explorer`.
- The epic's integration child takes the table's merge mode for `[epics] integration_review` (1 or 2), so it merges by
  itself once its review passes and the gate is green. This is intended (#223 decision 4: merge is auto after a passed
  review and green CI); the integration merge hold (`docs/backlog.md`, section 16) still applies.
- `close` and `effort` join `merge` as plan fields: migration 0047 (`backlog_items.close`, `backlog_items.effort`),
  `ItemPlan`, `plan_add`, `plan_edit` and `analysis_brief`. `backlog edit` takes `--model`, `--review`, `--merge`,
  `--close` and `--effort`, so the user can set any planned flag on a ticket.
- Users of the table: every start from a plan (`planned_request`: `backlog start`, the epic runner, respawns), the analyzer
  spawn (`backlog analyze`), the reviewer lead spawn, and the unnamed merge mode, model and effort of a plain spawn. A
  respawn keeps the old task's model and merge mode over the table, as it did before.
- A plain spawn (`spawn`, `part_spawn`, CLI `spawn`) still plans no review unless `review` is given, so with no review
  it gets merge `ask`. The spawn surface
  changes in B10 (#452), which removes `decided_by`, `reason`, the close and review tables in the rules, and more.
- The analyzer names `review` and, only when it differs from the table, `model`. It leaves close, merge and effort to the
  table unless the item says otherwise (`rules/explorer.md`).
- `MergeFacts` moved from `ops::flags` to `core::flags` and gained `done_check`. It replaces the fixed `default_merge: Ask`,
  so `planned_merge` and `unnamed_mode` fall back to the table and no longer fall back to `ask`.

Update 2026-12-09: the merge row is now `auto` at every review level and kind except `done_check` kinds and `merge = "human"` projects; `strict_guarded` and the allowed asks left `MergeFacts` (`2026-12-09-one-merge-flow.md`).
