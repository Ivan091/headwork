# 2026-12-17: The Stop gate has three ways out

Item #813, part 1 of the plan for #811 (workers sit quiet in a not-done state until the user types). The plan's gap
analysis found 36 quiet gaps (63 h) in a week, all on stops the enforced `stop-unfinished` let through: a user who typed
within 300 s (31 h), a task in review where only the `Log` rule `stop-wait-unwatched` fired (17.5 h), an ask already
answered earlier in the turn (8.6 h), a `report blocked` (5.1 h), a merged task with a `Log` rule only (0.8 h).

## The rule

A worker of an open task ends its turn only by one of three ways out:

1. **Done:** the `done` tool (the task leaves the open states), or `report done` while working, whose checked close runs
   at this stop; a refused close is `stop-reported-done`.
2. **An ask open now:** an open or pending ask of the session, or of the task as the tick counts it
   (`Store::ask_open`). The turn-wide `asked` (any `AskUserQuestion` since the prompt, answered or not) stays for
   review rules and the pull request comment rule, not for this one.
3. **Something running will wake it:** a live `headwork wait` (whatever it watches), a running, gated or queued job, a
   live part, or live background work.

- It covers the `working`, `in_review` and `merged` states. `stop-wait-unwatched` is folded in: its text is the hint the
  refusal appends when a target nothing watches exists, and the id is retired (it still parses). `stop-merged-not-done`
  is the refusal for a task whose pull request merged with no unwatched target left, and it is enforced.
- The user's presence (`user_present`, `[hooks] stop_presence_secs`) no longer excuses a worker: a prose answer to the
  user is the 31 h leak. The console and the desk are not workers and are not covered.
- `report blocked` alone is no way out: a blocked worker asks, or blocks its item with `item_block` (`event`) and calls
  `done`.
- Exempt: review parts (kind `review`, held by `review-unfinished`), `keep` tasks, the desk and the console. Explorers
  and analyzers are covered.
- `MAX_BLOCKS` stays 3; the tick's nudge (part 2, #814) is the backstop for the stop that the cap lets through and for
  turns that end with no `Stop` hook at all.

## Background work

The turn-wide count (starts against notifications since the user's last prompt) forgot work when the user typed during
it, and counted every `Monitor` event as a finish. `Store::background_live` now reads the whole session: a start
(`tool-used`, `background`) carries the id Claude Code answered with (`backgroundTaskId` for `Bash`, `taskId` for
`Monitor`, `agentId` for `Agent`) as `key`, and stays open until a notification prompt names the same id and is `final`
(a `<task-notification>` with an `<event>` is a `Monitor` event, not final), or a `TaskStop` (`KillShell`) names it as
`stopped`. The plugin's `PostToolUse` matcher adds `TaskStop` and `KillShell` for this. Starts with no id count within
the turn as before. When the stop would still be refused, the hook also reads the process tree: a shell `claude` runs
(`slots::busy_shells`, the probe behind the tick's `background_wait`) counts as background work. A `claude` the hook
cannot find counts as running none, so a failed probe costs at most three refusals, never a silent stop.

The same reading is `TurnSoFar.background`, so the tick (`ops::waiting::busy_facts`, `background_wait`) and the gate
agree, and both read the shell through `ops::waiting::claude_runs_shell` (the tick counts a `claude` it cannot find as
busy, the gate as idle). A keyed start also ends at a `session-end` event of the session (the `claude` that ran it is
gone, or switched conversations) and after `BACKGROUND_MAX_AGE` (24 h), so a lost notification cannot excuse the
session for good. A prompt may carry several `<task-notification>` blocks: the event's `ended` list names every task id
they end, and a subagent's hand-back ends the id it names (`from` is the `agentId`). Any shell `claude` runs counts,
a stale one too (decision 6 of the plan): the tick's nudge is the backstop for a wait that never ends.

`closes_on_stop` follows the same ways out: the close after `report done` runs unless an ask is open now (`ask_open`,
no longer the turn-wide `asked`) or something runs. `ask_open` leaves out an ask of a dead session, as the tick's
`open_ask_for_task` does.

A new index `events_session` (`session_id`, `id`, migration 0067) keeps the session-wide reads cheap.

## Risks taken

- More refusals while the user chats: a worker answering in prose ends with an AskUserQuestion or is refused, at most
  three times. A task whose every turn waits on free text pays that each turn; `2026-12-20-await-input.md` gives it a way out.
- A start whose final notification never arrives keeps the session counted as busy; the tick's nudge is the backstop.
