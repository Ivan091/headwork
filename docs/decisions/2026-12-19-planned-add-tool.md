# 2026-12-19: the planned add tool (part 2 of #797)

Carries out part 2 of `2026-12-16-planned-items-start-at-once.md` (option C). The user accepted these choices.

- **One transaction.** `Store::add_planned_backlog_item` adds the item, writes its plan, logs the `DeskPlan` move and sets
  `go_at` in one immediate transaction. The analysis runner never sees the item without its plan.
- **A refused go makes an idea, and the brief stays in `plan.brief`.** For `NotTyped`, `PlannedEpic`, `PlannedForUser`,
  `PlannedMainOnly` and `PlannedKindNotListed` the transaction is rolled back and the item is committed as a plain idea,
  as a `start: "idea"` add does. This amends section (c) of the 2026-12-16 decision, which kept the brief as notes. The
  reply gives the guard's reason.
- **A user-only command refuses the whole add.** The brief is checked first, as `plan_at_desk` and `analysis_brief` do,
  and nothing is written.
- **No brief uses `item_brief`.** A `start: "go"` add without a `brief` stores the brief Start now would make.
- **`start` is console-only.** `console_dispatch` handles the go itself because only it knows the session id; there is no
  new `WritePath` and no CLI flag. The dashboard Add and the worker tier are unchanged.
- **The plan output** is a `plan` output titled `Desk plan`, meta `{ "by": "desk", "session": <id> }`, stored by kind so a
  later analysis replaces it.
- **Replies.** `#<id> started <task>`; `#<id> waits: <why>` with the first that holds of `dispatch paused`,
  `waits for #N`, `held by <task>`, `In progress N/M`; `#<id> failed: <error>`. The pump's other lines follow.
- **Config.** `[dispatch] planned_start = "go" | "idea"`, default `go`; a Warn lint when it is `go` with empty
  `start_now_kinds`.
