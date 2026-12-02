# 2026-12-02: stages reach the items, the board CLI and the digest (backlog #362, step 2 of option B)

Display only: no store migration. Choices taken:

- **`analyzed` mark.** `Marks.analyzed` holds the open Backlog items whose event log has an analysis move
  (`Store::analysis_logged`, the call `backlog_answer` uses), not `item_analyzed`, which also counts epic children and
  For-you items. `Card.analyzed` carries it; the page shows the chip `analyzed` or `not analyzed` on Backlog cards.
- **`headwork board --items`** prints the seven stage names with their counts, each item and its task, then the board.
  Plain `headwork board` always puts the stage word in brackets on each top-level task line (`[Working]`); parts show none.
  The word comes from the same kanban build as the dashboard (`render::stage_names`).
- **Digest lines keep their shapes and gain a prefix**: `[Your review] blocked #12 (decision): ...`,
  `[Backlog] backlog #4: ...`, `[Stuck] blocked #3 (task_lost): ...`. The stage is told from the item's status alone
  (`core::kanban::item_stage`): backlog, decision blocks and the other blocks. Items in progress have no prefix, since
  their stage depends on the task.
