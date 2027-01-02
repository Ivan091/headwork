# Glossary

The words headwork uses, as the code and the live docs use them today; `docs/decisions/` wins where it is newer. The glossary in
`docs/history/design.md` is history (root and child era); `docs/overview.md` is the current overview. `reference.md` lists the commands and config keys.

## Work items

| Term | Meaning |
|---|---|
| ticket = backlog item | One row in the store with a number `#id`. Its page (`item_show` / `backlog show`) lists the linked tasks, PRs, reviews, asks, recaps and outputs. Not a Jira ticket. |
| idea | An open top-level item with no go yet. It shows in `backlog list` but not on the board. |
| epic | An item of kind `epic` that groups child items. Only one level deep. |
| child item | An item whose parent is an epic. The epic runner starts each one when its dependencies are done. Each merges to master on its own; there are no integration branches. |
| task | A queued or running unit of work, named `<project>-<slug>`. Every task starts from a ticket. It runs one session in its own worktree. |
| shown name | What the Claude app lists, the default tab title shows and `SendMessage` addresses. For a task that works on one backlog item: `<id> <title>` (at most 40 characters), `a<id>` for an analysis, `r<id>` for the first review part, `<id> <part>: <title>` for any other part. A task with no item, the desk and the consoles keep the slug or their title (`<project>-<slug>` when a live task of another project has that slug). Stored in `sessions.rc_name` at spawn and fixed for the session's life; the CLI also takes it, and a bare slug when it is unambiguous (`docs/decisions/2027-01-02-readable-session-names.md`). Slugs, which name branches and worktrees, start `a<id>` for an analyzer, `i<id>` for a build task, `e<epic>-<child>` for a child. |
| standing session | A task whose `keep` flag is on: it stays open across many pull requests until the user releases it, and its rules carry `## Standing session` instead of `## Closing yourself`. |
| keep (verb) | The user making a task a standing session: `--keep` on `headwork backlog add|start`, `keep: true` on the console's or desk's `backlog_add` and `backlog_start`, `task_keep` for a live task after the user's go, or `keep` typed in the task's tab. It sets `keep` (event `keep-set`, with `via`); a worker never does (`keep-not-user`), and `keep` is refused with `close` `silent`. |
| release (a session) | The user ending a standing session: `headwork close <name>`, the console's or desk's `task_close` after the user's go, `release` typed in its tab, or `Release the loop` picked in the ask of a stopped improvement loop. It clears `keep` (event `keep-cleared`); `close` and `task_close` then run the checked close, and a worker never releases one. |
| headwork release | A published version of headwork, and making one: `headwork release`, the `release` tool (`docs/autoupdate.md`). What a typed `release` means is in "Words with several meanings". |
| part | A session a task starts as a tab (`part_spawn`), slug `<task>-<part>`. A part has no parts of its own. It is not a child item. |
| kind | A free-text word on a task. `code` is the default for an item and a planned epic child; `spawn` without `--kind` uses `task`, a kind with no special treatment. `explore` is read-only and writes a report. `silent` closes without asking. `review` is a reviewer part. Main-only kinds run in the main checkout with no PR. |
| `planned_start` | `[dispatch]`: what a console or desk `backlog_add` does with an item the user planned: `go` (default, the item starts at once when there is room) or `idea`. The call's `start` overrides it. |
| `start_now_kinds` | The kinds `backlog start --now` starts without analysis: `code` and `explore`. |
| owner | `user` or `agent`. An item whose text starts `For you:` is the user's: it is never analyzed, and starting it only records that you are on it. |
| go | Your mark that an item may start (`backlog edit --go on`). It moves the item to To Do, and the item runner starts it. Since 2026-12-13 a finished analysis starts the item by default. |
| dependency (`after`) | Item waits for item, many to many. `spawn --after` is a separate task-level mechanism. |
| start hold | A queued task that waits because another live task of the same project has the same `migration` or `scene` fact. |
| outputs | Stored on a ticket: `report`, `plan`, `decision`, `preview`, `render`, `note`, `pr_summary`, `review_summary`, `link`. |
| unread | A done explore item with a result you haven't marked read (`headwork read` / `unread`). |
| board columns | Analyze, To Do, In progress, Needs you, On hold, Paused, Standing. Done items leave the board. |

## Sessions and roles

| Term | Meaning |
|---|---|
| sandbox home, eval home | Homes told by their path. `target/headwork-dev/<name>` runs only store commands on fakes; `target/headwork-eval/<name>` runs the real lifecycle over its own projects (`docs/operations.md`). |
| session | One Claude process. States: `starting`, `live`, `ended`, `gone`. |
| stored role | Only three values: `worker`, `console`, `desk`. |
| worker | Any task session, whether the task's own or a part. |
| analyzer | An `explore` task linked to one item. It writes the plan; its verdict is `single`, `epic` or `reject`. |
| reviewer part | A part of kind `review` that runs a review. It never edits. |
| reviewer / node | A subagent that runs one node of a review flow. |
| helper | A short-lived program in its own tab (`helper_tab`). |
| subagent | An `Agent` call inside a session, with no tab. |
| console | Haiku. headwork's tools only: no shell, no files. It reports state and passes your steering on. |
| desk | Opus. Every tool, but no edits, git writes, builds or delivery inside a project. Project changes become tickets. |
| host / launcher | The multiplexer (`zellij` on the Mac) / the process a pane runs. |
| job | A long process registered with headwork. States: `running`, `stopping`, `parked`, `done`, `failed`. At park it does one of `checkpoint`, `rerun`, `finish`. |
| worktree / main checkout | A task's own checkout / the project's `main` folder. |

## Flow and states

| Term | Values |
|---|---|
| task state | `queued`, `spawning`, `working`, `needs_user`, `in_review`, `merged`, `closing`, `closed`, `dropped`, `failed`, `interrupted`, `parking`, `parked` |
| task status (`status` roll-up) | queued, working, needs you, in review, finished, failed, interrupted, parked, dropped |
| item status | `backlog`, `in_progress`, `blocked`, `done`, `cancelled` |
| block reason, waits on you | `decision` (analysis to review), `task_lost`, `partial`, `dep_cancelled` |
| block reason, waits on something else | `depends`, `event` |
| block reason, paused | `paused`, `dep_paused` |

| Term | Meaning |
|---|---|
| queue | Tasks waiting to start. |
| slot | A CPU/GPU gate slot (`gate run`). The worker slot is retired: session caps were removed on 2026-12-03, and its names (`takes_slot`, `SlotClaim`, "waiting for a slot") went on 2026-12-19 (`has_session`, `holds_session`). |
| WIP limit | A per-column cap (`headwork limit`); In progress is seeded to 5. It limits only the item and epic runners. There are no session caps any more. |
| dispatch pause | Nothing new starts and nothing stopped comes back; live work keeps running. |
| runners | Item runner, epic runner, analysis runner. |
| improvement loop | A standing session with a goal (`loop_goal`), which works in cycles, one change and at most one pull request each, until a stop or your release. Only the user starts one (`--loop` on `headwork backlog add\|edit`, or `loop` through the console or the desk) and ends it (`loop off`) (`docs/internals.md`, "Improvement loops"). |
| stop (of a loop) | A refused cycle start that stands until the user answers: too many cycles in a row without a merge, or without a better metric. |
| cycle (of a loop) | One change of an improvement loop, from `loop_cycle` `start` to `end`, with at most one pull request. |
| tick | The reconcile loop: a full pass every 300 s, a fast pass every 60 s. A tick condition is a standing condition it reports. |
| close | The checked end of a task: session, pane, process tree and worktree removed and verified. |
| drop / cancel (task) | `task_drop` and `task_cancel` (console tools) both drop the task and close it; they differ only in the reason recorded (`task_drop` takes one, default "dropped from the console"). |
| backlog cancel | The item becomes `cancelled`. |
| backlog later | A blocked item goes back to the backlog. |
| backlog retry | Respawns a `task_lost` or `partial` item, or one in progress with no live task. |
| reap / clean | End stray processes / remove the worktrees of merged or closed tasks. |
| park / resume / restart | Machine-level: stop everything at a safe point / bring it back / both, with a tick restart in between. |

## Review and merge

| Term | Meaning |
|---|---|
| review level | 0 none; 1 light (the default); 2 standard, with a verify stage; 3 strict, with challengers, a second round and Opus. |
| review flow | A TOML graph of nodes; the flows are `code` and `plan`. |
| review finding | Severity `important`, `nit` or `doubt`. States run from `open` to `fixed`, `disputed`, `asked`, `user-kept`, and so on. |
| merge flag (task) | `ask` or `auto`. The flag table gives `auto` unless the project's merge policy is `human`; `MergeMode::default()` (`ask`) is only the type's fallback and no task takes it from there. Rules, `spawn --help` and `docs/decisions/2026-12-09-one-merge-flow.md` agree. |
| merge policy (project) | `deliver` (the default) or `human`. A `human` project refuses `auto`, so its tasks are `ask`. |
| gate | `headwork gate run cpu|gpu -- <cmd>`. |
| checks | The project's CI and its required `gate` job (the name is GitHub's; the word "gate" in headwork means only the CPU/GPU gate). |
| merged grace | The tick closes a merged, clean, idle task after 10 minutes. |

## Asks and reporting

| Term | Meaning |
|---|---|
| ask | Something waiting on you. Kinds: `question`, `review`, `permission`, `tool`. |
| named asks | `Merge`, `Close`, `Allow`, `Backlog`, `Proposals`. |
| tick ask | An ask no session owns (keep or delete a worktree, for example). Only `answer` settles it. |
| inbox | Open asks, PRs waiting on you, stuck sessions. |
| digest | The "Needs you" list, at most 10 lines. |
| proposals round | A problem, then numbered proposals, each with its own. Options: `Accept all and implement`, `Park`, `Drop`; typed: `3b`, `up to 4`, words. |
| report (tool) | A task's status: `progress`, `review`, `blocked`, `done`. |
| report (output) | The stored text on the ticket. Only this counts toward a checked close. |
| recap | A summary written at park or close (formerly "handoff"). |
| brief | The task text given at spawn. |
| migration note | `migrations/<id>.toml`. Step kinds: `agent`, `confirm`, `user`. |

## Rules and config

| Term | Meaning |
|---|---|
| hard rule | Code with an id such as `desk-edit`. Each rule's mode is fixed in code: enforce (refused) or log (shadow, allowed and logged; listed by `headwork shadow-report`). |
| guard | The code that applies the hard rules. |
| soft rule | Prose in `rules/<role>.md`. |
| config | One hand-written `~/.headwork/config.toml`. A `.headwork.toml` in a checkout is ignored (one warning per config hash). `config show --origin` shows each key as `file`, `detected` or `default`. |

## Retired words

| Old word | Say now |
|---|---|
| root / orchestrator | console, desk, CLI (removed 2026-12-08) |
| child | worker |
| handoff | recap |
| agentctl | headwork |
| todo | backlog |
| dropped (item) | cancelled |
| night list, groomed | go |
| Go/Park/Drop ask | proposals round, with Go as the default (2026-12-13) |
| web dashboard | console tools plus `headwork backlog` (2026-12-12) |
| `[hooks] enforce` | per-rule mode in code (2026-12-11) |
| `config.machine.toml`, config layers, `config sync` | one `config.toml` (2026-12-07) |
| `max_workers`, worker slots | WIP limits (2026-12-10) |
| epic integration branch | each child merges on its own (2026-12-10) |
| `heavy.sh` | `gate run` |
| `Review` ask (header) | `Merge` ask; the old header is still accepted (2026-12-19) |
| the item stage "review" after an analysis | `decision` |
| lead | task (its extra sessions are parts); `rules/lead.md` and stored values keep the name |
| keep task | standing session |
| gate (CI) | checks |
| park (an item), tick finding | `backlog later`, tick condition |

## Words with several meanings

| Word | Meanings | Which one is meant |
|---|---|---|
| release | a published version of headwork, or ending a standing session | Typed alone in a standing session's tab: that session ends and nothing is published. In a desk or a console: "release headwork" is the version, "release `<task>`" is the session, and a bare `release` is asked about, never guessed. In the docs, the `release-*` events and the `release` tool: the version, unless a session is named. |

The word came to mean two things on 2026-12-22 with the `release` tool; the charter's version 1 list wants this table empty, so
one of the two has to be renamed before then. Every other word means one thing; the renames of 2026-12-19 are in "Retired words" (`docs/decisions/2026-12-19-one-meaning-per-word.md`).
