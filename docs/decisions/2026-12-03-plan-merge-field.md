# `merge` as a plan field (2026-12-03)

Backlog #388, point 4 of the flow audit (`S:/Code/notes/flow-audit-2026-12-02.md`, section 6).

`review` was already a plan field of `plan_add`, `plan_edit` and `analysis_brief`; `merge` joins it.

- `merge` (`ask` or `auto`) is stored on the backlog item (`backlog_items.merge`, migration 0046, `ItemPlan.merge`) and
  read by the epic runner and `backlog start` through `planned_request`.
- A planned mode beats the configured default (`MergeFacts::named_or_default`) where `check_merge` lets it stand for the
  task's review, its allow-asks and its project's policy; otherwise the task gets the default or `ask`, so a plan never
  stops a spawn.
- `plan_add`, `plan_edit` and `analysis_brief` refuse `merge: auto` together with a `review` of 0 in the same call. A
  `review` of 3 is accepted: at spawn the task keeps `auto` only where `flags::strict_guarded` holds, else it gets
  `ask` (`docs/decisions/2026-12-03-merge-auto-level-3.md`).
- A planned `merge` is not a flag decision: no `decided_by`.
