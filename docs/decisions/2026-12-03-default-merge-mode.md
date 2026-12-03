# A configurable default merge mode (2026-12-03)

Backlog #385, point 1 of the flow audit (`S:/Code/notes/flow-audit-2026-12-02.md`, section 6).

Every spawn path hardcoded `merge: ask`, so no task was ever `auto` unless the orchestrator named it.

- `[merge] default` (`ask` or `auto`, `ask` when absent) and `[merge.kinds]` (a kind to a mode) set the mode of a spawn that
  names none. `[project.X] merge_default` and `merge_kinds` override them for one project; the order is project kind,
  project default, machine kind, machine default.
- Spawn (CLI and MCP), `backlog start`, the epic runner and the reviewer-part spawn all read it (`MergeFacts::unnamed_mode`).
- A default never refuses a spawn: where `check_merge` would refuse `auto` (project `merge = "human"`, no review, level 3,
  `allow_ask`), the task gets `ask`. An explicit `merge: auto` is still checked and refused as before.
- A defaulted mode records no flag decision; only a named flag needs `decided_by`.
- me-sim keeps video takes on `ask` with `merge_kinds = { video = "ask" }` under a `merge_default = "auto"`.
