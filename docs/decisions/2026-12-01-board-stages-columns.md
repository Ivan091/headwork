# 2026-12-01: the board's columns are the stages (backlog #361, step 1 of option B)

The design is `S:/Code/notes/ideas/board-stages-2026-12-01.md` (option B, chosen by the user). The board's columns become
Backlog, Analyzing, Your review, Up next, Working, PR review, Stuck. Choices taken:

- **Groups are gone.** The task status that was a heading inside In progress is a column now; `Column.groups` and
  `core::kanban::GROUPS` are removed. Display only: no migration, no store change, no change to the digest.
- **Planned and Queued merge into Up next**, with `Card.stage_label` telling a dependency wait (`waits for #12`) from a
  slot wait (`waits for slot cpu`) and a dead dependency.
- **Needs you is a badge.** `stage_status` derives the stage from the task's lifecycle state, open pull requests and parts
  when the rolled-up status is `needs you`, so the card stays in its real column; `lead::status` is unchanged. The page
  shows a red chip and edge, sorts such cards first in their column, and keeps the strip on top.
- **Stuck** holds Paused, Interrupted, Failed, Dropped and task-less items in progress, plus every blocked item that is not
  a decision.
- Left for step 2 (done in `2026-12-02-board-stages-items.md`): the `analyzed` mark on Backlog cards, `headwork board --items` and the stage word in the digest.
