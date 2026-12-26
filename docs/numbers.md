# headwork numbers

`headwork numbers` prints the figures that show what headwork's leverage is, per project and ISO week, so every later
feature can name the figure it moves (#841 decisions 3b and 11, epic #842, item #843). It is the instrument: it has no
number of its own.

```bash
headwork numbers                          # the history since 2026-11-14 (the baseline), one section per week
headwork numbers --since 30d --json       # a span back from now, a date or an RFC 3339 time; JSON for scripts
headwork numbers --no-read                # do not read new transcripts first (the spend figures use what is stored)
headwork numbers --record <ITEM>          # store the last finished week as a note output on a backlog item
```

Weeks are ISO weeks in UTC (Monday to Sunday), named `2026-W50`. `--since` snaps back to the Monday of its week, so the
first week is `partial` when the window starts inside it; the week that has not ended is `partial` too. The command reads
the store only; unless `--no-read` is given it first reads the transcripts changed since the last read, as `headwork usage`
does. It runs the same on Windows and macOS (the date arithmetic is in `headwork_core::numbers`, the counting in
`headwork-store`'s `numbers.rs` and `ops/numbers.rs`).

## The figures and their sources

| Figure | JSON key | Source |
|---|---|---|
| (a) code items merged | `merged` | `transition` events with `trigger` `merged` and `to` `merged`, on a task of kind `code` linked to the item as `worker` or `respawn` (`item_tasks`). An item counts once, in the week of its last such event. |
| (a) merged with no touch | `untouched`, `untouched_pct` | Merged items whose touches (below) are 0. Answered asks are not touches. |
| (b) touches per merged item | `touches`, `touches_per_item` | `prompt` and `transition` events of the item's tasks, up to the merge (below). |
| (b) asks per merged item | `asks`, `asks_per_item` | `ask-opened` events of the item's tasks, up to the merge. |
| (c) quiet hours with open work | `quiet_gaps`, `quiet_hours` | The quiet gaps of `headwork usage --stalls` (`headwork_core::stalls`: 30 minutes or more on a worker session with no ask, wait, background work or job open, review parts and standing sessions left out), by the week the gap ended in. Computed from events on each run, so past weeks follow the report's current rules. |
| (d) lost tasks | `lost_tasks` | `transition` events with `trigger` `process-lost`, once per task and week. |
| (d) lost sessions | `lost_sessions` | `session-state` events with `state` `gone`, once per session and week. |
| (d) long waits | `long_waits` | `transition` events with `to` `interrupted`, `failed`, `closing` or `spawning` whose task's next `transition` event is more than 30 minutes later, or that have none and are more than 30 minutes old. Each counts once, in the week the wait began (the number of epic #1009). |
| (d) long waits with an ask | `long_waits_asked` (JSON only) | Those of them with a row of `asks` for the same task created while the wait lasted. |
| (e) spend in sessions headwork did not start | `spend.unmanaged_pct`, `last_7_days.unmanaged_pct` | The `usage` rows of role `unmanaged`, over every role, priced as `headwork usage` prices them (API list prices, never a bill). |
| (f) estimate per merged item | `micros_per_item` | The estimate of every task linked to the item (`item_tasks`, any role) with its parts, from `usage`, over the items merged in the week. |
| (g) Opus share of subagent cost | `spend.worker_subagent_opus_pct`, `spend.task_subagent_opus_pct` | The `usage` rows of subagents (`agent_id` set), priced; the share of them on `claude-opus*` models. |
| (h) what the tick costs | `tick.tick_full_spawns`, `tick.tick_full_ms`, `tick.tick_ms_per_hour` | One row per full tick pass in `tick_passes` (spawns and milliseconds, written by `headwork tick --loop` after each full pass that succeeded; fast passes are not recorded; a pass that found `tick.lock` busy ran nothing and is not recorded; rows older than 120 days are dropped, so older weeks read `null` too). Per week, for the whole machine, not per project: the median spawns and the median milliseconds of a full pass, and the sum of their milliseconds per hour of the week in which at least one full pass finished (week and hour are of the finish time). `null` for a week with no recorded pass. |

| (h) item tool calls that fail | `tools.failed_pct` | `item-tool-call` events (`tool`, `ok`, `chars`), one per MCP call of `board`, `item_*`, `backlog_*` or `plan_*` by a managed session; the share with `ok` false. `headwork log` and the console's `log` tool leave these events out. |
| (h) refused outputs | `tools.outputs_refused_pct` | The `item_output_add` calls among them that failed. |
| (h) large `item_show` results | `tools.large_shows_pct` | The `item_show` calls that answered with over 20,000 characters, of those that answered. |
| (h) ticket reads around the tools | `tools.db_reads` | `ticket-db-read` events: a shell command (seen by `PreToolUse`) of a managed session that runs a database reader (`sqlite3`, `python` and the like) and names both `state.db` and `backlog_items`, `backlog_deps`, `item_tasks` or `item_outputs`. |

| (i) loop cycles | `loop_cycles` | Rows of `loop_cycles` that ended in the week (#863). |
| (i) loop merges | `loop_merged` | Pull requests of cycles that ended `merged` or `reverted`, each once, in the week of the first such cycle. A `reverted` cycle with no pull request counts by itself. |
| (i) untouched loop merges | `loop_untouched` | Those whose cycle's task had no touch (below) between the cycle's start and end. |
| (i) failed cycles | `loop_failed` | Cycles that ended `failed` or `abandoned`. |
| (i) loop merges reverted | `loop_reverted_30d` | Merged loop changes taken back within 30 days of the cycle's end: a cycle ended `reverted` with the same pull request, or the project's default branch (as last fetched) has a `Revert "` commit naming it (`#N`, `Reverts ...#N` or the hash of its merge) or merges a `revert-N-` branch. `null` when the commits cannot be read. Counted in the week the change merged, so the newest 30 days can still rise. |

The (h) figures are all projects together, per week and as `last_21_days`
(`docs/decisions/2026-12-22-agent-backlog-tools.md`). Nothing before the change that added the events is counted. A read
through a script file the command only runs is not seen, a refused command is counted, and sessions headwork did not
start leave no event.

Project and week of a merged item are its backlog item's project and the week of its merge; a stall belongs to the project
of its task; a lost task, lost session or long wait to its task's project. Figures in millionths of a dollar are `*_micros`.

### The feature number of improvement loops (#854)

Untouched merged changes per week from loops (`loop_untouched`): at least 5 a week 30 days after the switch (#872), with
fewer than 1 in 10 loop merges reverted (`loop_reverted_30d` against `loop_merged`).

### Touches (b)

A touch is something the user did by hand to get the item merged. It is either

- a **typed prompt**: a `prompt` event of one of the item's tasks with `cross_session`, `notification`, `neutral` and
  `pr_comment` all false (the same test `usage --stalls` uses for "the user typed it"), and not the first prompt of its
  session, which is the launch prompt headwork sends; or
- a **manual move**: a `transition` event by actor `user`, `desk` or `console` with trigger `force-close`, `drop`,
  `begin-closing`, `resume` or `retry-launch` (a close, a drop, a restart of the session or a retry of the launch).

Only events up to the item's last merge count; the clean-up after the merge is not a touch. An answered ask is not a touch,
so `untouched` is the share of items merged with the user doing nothing but answering.

### (e) Sessions that count as "not started by headwork"

The 3-month number: from 12% (2026-12-11 to 12-18) to under 5%. A session counts as **not started by headwork** when its
transcript has no session row in the store, so `headwork usage` tags its responses with role `unmanaged`: a `claude` the
user started by hand, in any folder. Sessions that headwork started count as managed in every role: `worker`, `lead`,
`part`, `orchestrator`, `console`, `desk`, `helper`.
The share is that role's estimate (main sessions and their subagents) over the estimate of every role in the same window.
Each week's figure is its seven days; `last_7_days` is the window ending now, the one the 12% was read on. On 2026-12-18
`last_7_days.unmanaged_pct` is 12%.

### (g) Which subagents count

#847 measures "the Opus share of worker subagent cost" against at most 25%. `worker_subagent_opus_pct` is exactly that: the
subagents of sessions whose usage role is `worker` (about 91% over 2026-11-14 to 2026-12-18). Since 2026-12-09 no session
carries role `worker` any more (item sessions run as `lead` or `part`), so that figure reads `-` (no spend) from the week
of 2026-12-07 on. `task_subagent_opus_pct` therefore adds the roles `lead` and `part`: every session that works a task.
Read #847 on the second one unless the first has spend again.

## Reading the history

- Backlog items exist since 2026-11-26 (`backlog-added`), so the weeks before that show no merged items; the merged tasks of
  those weeks have no item to count.
- `prompt` events carry the `notification` flag only since 2026-11-22 and `neutral` since 2026-12-06; before that, headwork's
  own notices count as typed prompts, so the touches of 2026-W46 to W48 are overstated.
- No usage rows of sessions headwork did not start are stored for 2026-11-23 to 2026-12-06 (`headwork usage --gaps` lists
  what transcripts cannot show), so `unmanaged_pct` reads 0% in 2026-W48 and W49. That is a gap, not a measurement.
  2026-W46 is partial and reads 76%, because its stored managed spend starts on 2026-11-14 while the unmanaged rows run
  from 2026-10-25.
- A merged item whose pull request merged and whose tasks were then relinked counts in the week of its last merge.

## The weekly ticket output

`headwork numbers --record <ITEM>` stores the last finished week as a `note` output on the backlog item, titled
`Weekly numbers <week> on <machine>` (`[machine] name` of the config, else `this machine`) with the week's table as its body
and the week's figures as its `meta`. Storing it again for the same week and machine replaces the output; another machine's
output has another title, so each machine keeps its own on the same ticket. Nothing runs it on a schedule: run it once a
week, on each machine, from the scheduled task or by hand.

## Checked by hand

2026-W50 (Monday 2026-12-07), against `headwork log <task> --json`:

- Counted again outside the program, from the same `events` table with the definitions above: headwork merged 106 items, 82
  untouched, 80 touches and 30 asks; me-sim 27 items, 16 untouched, 22 touches, 121 asks; claude-config 3 items, 3 untouched.
  The program printed the same.
- Item #481 (task `headwork-e223-481-223-child-split-out`, merged 2026-12-07T22:38:26Z): `headwork log` shows three prompts
  in session `aa3b42` (the launch prompt, one notification, one typed at 19:26), a user `resume` at 22:30:25 and a first
  prompt of the new session at 22:30:32 (the launch prompt), the merge at 22:38:26, and a user `force-close` the next day.
  Touches: 1 typed prompt + 1 resume = 2; the force-close after the merge is left out; asks 0. The program printed 1 typed,
  1 manual, 0 asks for it.
- `last_7_days.unmanaged_pct` is 12%, the figure the 3-month number starts from.
