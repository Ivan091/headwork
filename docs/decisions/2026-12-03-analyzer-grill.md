# 2026-12-03: the analyzer grills the user and `analysis_finish` carries out Go, Park or Drop

Backlog #386 (`docs/backlog.md`, section 15, "The grill"). Before `analysis_finish` the analyzer asks the user its open
questions in batched `AskUserQuestion` rounds (4 questions of up to 4 options per ask, follow-ups until none remain) and
ends with one question headed exactly `Go` with the options Go / Park / Drop, asked alone when it has no questions.

The user's answers:

1. **Go**, until backlog #387 adds an automatic start: as before, the item is blocked `decision` (Review), with the note
   `analysis ready: <verdict line>, go`.
2. **Park and Drop are carried out by `analysis_finish` itself**: after the analysis block, Park moves the item back to the
   backlog (a move of kind `later`), Drop cancels it with the reason `dropped at the grill`. The guard allows the analyzer
   this only for the user's recorded pick.
3. **The answers are stored from the hook**, the user's real picks and never the agent's claim: events, a `decision`
   output on the item with every question and answer, and a fixed `## Answers` section in the plan file. No store
   migration.

The choices taken here:

- **`MoveVia::Grill` reads "linked" from the block's own event.** The analysis block ends the link, so the worker's
  `NotLinked` check would refuse the follow-up move. Instead of skipping that check, the store sets `linked_to_actor` for a
  move `via grill` to whether the newest `backlog-moved` event into the block names the acting task: only the analyzer
  that made the block can park or drop it, and the guard keeps checking the actor first. The rows: `Worker` only, from
  `blocked` `decision` with `analysis_block`, no live task; to `backlog` as `later`, to `cancelled` as `cancel` with a
  reason that is not empty. Every other `via grill` move is `NotAllowed`.
- **The moves are one transaction** (`Store::move_backlog_item_steps`): the block and the Park or Drop after it land
  together or not at all. The plan file and its `plan` output are written before, and rendering is idempotent, so a retry
  after a failure is harmless.
- **The pick is the label's first word, without regard to case**, among the question's own option labels: `Go
  (Recommended)` is Go; typed text names no option and picks nothing, and so does an answer that names two picks. Only
  events after the newest `analyze` move that linked the task count, so a re-analysis grills again.
- **The pick check comes after the verdict check**, so an analyzer learns about a missing `analysis_brief` or children
  before it asks the user to decide.
- **`## Answers` leaves the `Go` question out of its numbered list** (`N. <question> — <answer>`, an em dash between
  spaces, `ANSWER_SEPARATOR`) and ends with a `Pick: <go|park|drop>` line, so the file says what was decided. The
  `decision` output keeps every question, the `Go` one included.
- **The answers output replaces its older copy.** Decisions never supersede by title (they are a log), except the output
  titled `The user's answers` (`ANSWERS_OUTPUT_TITLE`), which the hook rewrites after each ask; the per-ask decision rows
  stay as they were.
- **A dropped epic keeps its children**, as a user's cancel of an epic does (`ops::backlog::cancel` cancels the epic
  alone); the result's `next` says how many children are still open.
- **The orchestrator pushes nothing when `analysis_finish` lands**: the analyzer already sent the plan file and a
  `PushNotification` at its grill.
