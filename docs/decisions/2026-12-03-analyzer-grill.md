# 2026-12-03: the analyzer grills the user and `analysis_finish` carries out Go, Park or Drop

Backlog #386 (`docs/backlog.md`, section 15, "The grill"). Before `analysis_finish` the analyzer sends the draft plan
file, asks the user its open questions in batched `AskUserQuestion` rounds (4 questions of up to 4 options per ask,
follow-ups until none remain, a `PushNotification` before each ask, since the `ask-push` rule counts a push within
600 s) and ends with one single-select question headed exactly `Go` with the options Go / Park / Drop, asked alone when
it has no questions. After `analysis_finish` it sends the finished plan file again.

The user's answers:

1. **Go**, until backlog #387 adds an automatic start: as before, the item is blocked `decision` (Review), with the note
   `analysis ready: <verdict line>, go`. Superseded for Go by `2026-12-04-auto-start-after-go.md`: a Go now starts the
   item.
2. **Park and Drop are carried out by `analysis_finish` itself**: after the analysis block, Park moves the item back to the
   backlog (a move of kind `later`), Drop cancels it with the reason `dropped at the grill`. The guard allows the analyzer
   this only for the user's recorded pick.
3. **The answers are stored from the hook**, the user's real picks and never the agent's claim: events, a `decision`
   output on the item, and a fixed `## Answers` section in the plan file. No store migration.

The choices taken here:

- **`MoveVia::Grill` has a fact of its own.** The analysis block ends the link, so `MoveFacts::made_analysis_block` (the
  newest `backlog-moved` event into the analysis block names the acting worker's task) says whose block it is, and the
  grill rows are exempt from the generic worker `NotLinked` check on the link; a worker that did not make the block is
  `NotLinked` there instead. The rows: `Worker` only, from `blocked` `decision` with `analysis_block`, no live task; to
  `backlog` as `later`, to `cancelled` as `cancel` with a reason that is not empty. Every other `via grill` move is
  refused.
- **One transaction, one narrow store method** (`Store::finish_analysis`): an epic's children cancels for a Drop, the
  analysis block and the Park or Drop after it land together or not at all. The plan file and its `plan` output are
  written before, and rendering is idempotent, so a retry after a failure is harmless.
- **A pick is strict.** It counts only when the `Go` question is single-select, its options are exactly Go, Park and Drop
  (each label exactly its word, optionally followed by ` (Recommended)`, without regard to case), and exactly one was
  picked. `Drop later`, typed text or two picks are no pick, and such an answer to a `Go` question logs a null pick that
  clears an earlier one, so the newest answer always decides. Only events after the newest `analyze` move that linked
  the task count, so a re-analysis grills again.
- **Go needs a verdict that can start.** Go with verdict `reject` is refused ("change the verdict to single or epic, or
  ask again"); on a reject the analyzer recommends Drop or Park.
- **The pick check comes after the verdict check**, so an analyzer learns about a missing `analysis_brief` or children
  before it asks the user to decide.
- **The answers are one rendering of the events.** `## Answers` and the `decision` output `The user's answers` hold the
  same text (`core::backlog::render_answers`): a numbered list `N. <question> — <answer>` (an em dash between spaces,
  `ANSWER_SEPARATOR`) without the `Go` question, or `none`, then a `Pick:` line. The events stay the source of truth: the
  answers and pick events are logged in one transaction, and the output, rebuilt after them, is rebuilt again at the next
  ask if it failed.
- **The answers output replaces its older copy by an explicit request flag** (`Replaces::SameTitle`), set only by the
  grill code; the generic outputs layer keeps no title of its own, and other decisions still never replace one.
- **A dropped epic takes its open children with it**: one predicate in core, `drop_cancels_child`, says which: every
  open child (in the backlog, in progress or blocked) that no live task works on, so an in-progress child whose task
  ended goes too. The store's cancel loop and the count in `next` both come from it (the children it skips while open are
  returned as `kept_open`). In the one transaction the analysis block comes first, then the children, then the epic's own
  cancel. The child's cancel is the analyzer's own grill row (`BacklogActor::Worker` `via grill` with its task, the fact
  `in_grilled_epic`: the child of an epic in an analysis block that task made, a reason required), so the event names the
  task that did it, not an explorer with no task. A done or cancelled child stays as it is; a child a live task works on
  stays open. Nothing is read after the commit: the result is built from what the transaction returned.
- **The answers output is rebuilt at `analysis_finish`** from the events, before the moves, as well as after each
  answered ask; `item_output_add` refuses its title, so only the grill writes it.
- **Hooks are never run by hand.** The new guard rule `worker-hook-cli` refuses a parsed `headwork hook ...` (help and
  version aside) in a worker's or explorer's shell, since a forged `PostToolUse` input could record a pick the user never
  made. It is a narrow shadow rule, like every other: it logs a would-deny and blocks only when listed in `[hooks]
  enforce_rules` (the user's decision of 2026-12-04, after review round 2 tried an always-enforced rule with a raw-text
  scan). Since 2026-12-04 (#458) it is enforced; see `2026-12-04-role-from-the-store.md`. The threat model: the guards stop mistakes, not an adversary running as the same OS user, who could also write
  `state.db` directly or hide the call from any command-string parser; binding the hook to a per-session secret or the
  parent PID fails for the same reason, since hooks and the worker's Bash share the session's environment and process
  tree. What a forged pick does is reversible: a Drop is undone with `headwork backlog reopen`.
- **The orchestrator pushes nothing when `analysis_finish` lands**: the analyzer already pushed before each of its asks.
