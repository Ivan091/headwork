# 2026-12-08: The orchestrator switched off by config, with a way back

Backlog #382 (epic #223, child C9; plan `S:/Code/notes/ideas/223-vision-user-2026-11.md`, rows 14 to 16 and phase E).
Every other child of #223 has merged, so each duty the orchestrator had runs in code, in the dashboard or as a CLI the
user runs. This change adds the switch and moves or retires the standing rules; #383 (C10) removes the orchestrator
after a period with it off.

## The switch

`[orchestrator] enabled` in `config.toml`, default `true` for now (`core::config::OrchestratorConfig`). With `false`:

- `headwork orchestrator` refuses (`ops::launch::ORCHESTRATOR_OFF`) and points at the dashboard.
- The tick's orchestrator sinks use only the notifier. `tell_orchestrator` takes the finding it reports (spawn timeout,
  launch retry, night resume, lost pane, merged grace, review failed) and sends the text through `notify_finding`, so
  `[notify] push` decides whether it pushes; no notice is left in `update.json`. While the host does not answer, a
  notice that would push is held as a `notice-held` event and sent once it answers (stage `held_notices`, cursor
  `notice-sent`), so a lost session while wmux is down still reaches the user. A failed review respawn is told by its
  standing `review-failed` finding alone, so it pushes once. `wake_orchestrator` keeps its
  `notify_finding(stuck)` and types nothing into a pane. `push_outbox`'s host notification is the whole delivery. A
  tick-raised ask's reminder names `headwork` as the asker.
- The tick starts the dashboard (stage `dash`, `ops::dash::DashStarter`) when `[dash] enabled` holds and nothing serves
  its port, without `--open`, and logs `dash-started`. Before, only `headwork orchestrator` started it, so with no
  orchestrator a reboot would leave the user with no page and no phone access. A server that does not start is a
  `tick-error` finding.
- Park and resume leave the orchestrator out: `park::begin_orchestrator` and `resume::orchestrator_to_resume` answer
  none. An orchestrator session still running is neither asked, recorded nor closed.
- The graph draws no orchestrator node (`Graph::without_orchestrator`). `ops::graph::graph` takes the view
  (`Orchestrator::of(config)`) as an argument of its own, apart from the query a URL names, so no caller can draw it by
  forgetting a field. Edges to it go with it.
- `{orchestrator}` and a top-level task's `{parent}` in the rules are `headwork` (`NO_ORCHESTRATOR_ADDRESS`), and every
  worker's rules gain the section "No orchestrator" (`rules::NO_ORCHESTRATOR_RULES`): the report on the ticket and the
  `report` tool are what reach the user; a lead proposes other work with `backlog_add`, any other worker (which has no
  `backlog_add`) names it in its report. The address is part of the rules hash, so a switch reaches running sessions
  as a rules refresh. A `SendMessage` to `orchestrator`, `root` or `headwork` is refused by the `PreToolUse` hook with
  `hook::UNSENT_REASON` and logged as `message-unsent`, the message kept in the event; it is not a guard rule, since no
  session exists to take it.
- `headwork doctor` adds two checks: `notifier` (the host answers, so notifications reach the user) and `dash` (a
  server on the dashboard port accepts the saved write token; `[dash] enabled` false fails). Both fail otherwise: with
  no orchestrator they are the only way the user hears from and steers headwork. The `orchestrator` check reads "off
  by config" and warns when an orchestrator session runs anyway.

The way back is `enabled = true`: the next session start or tick renders the rules with the orchestrator's address
again, `headwork orchestrator` starts, park and resume take it in, the tick leaves notices again and stops starting the
dashboard (one already running keeps running). Nothing is stored differently while off, so nothing needs undoing.

## Choices

- **Notifier lines go through `notify_finding`, not a new policy.** Each sink already had a finding beside it, so
  `[notify] push = "failures"` keeps the informational ones (launch retried, closing after merge) in the digest without
  a new key.
- **Refuse, do not swallow, a message to `headwork`.** Allowing it would fail in Claude Code anyway (no such session);
  refusing with the reason tells the worker in the same turn what counts instead.
- **The tick starts the dashboard only while off.** With the orchestrator on, its launch keeps doing it, so today's
  behaviour is unchanged.
- **`config_sync` after a merged config change is moot.** The brief asked the tick to run it "when the sources file
  says so"; #492 retired the layered config, `sources.toml` and `config sync` on 2026-12-07
  (`2026-12-07-retire-config-sync.md`). `config.toml` is one hand-written file whose versioned copy claude-config's
  `install.sh` copies in, so the tick has nothing to sync and no notifier line to send. `tick --install` stays the
  user's CLI.

## Standing rules: where each one went

`rules/orchestrator.md` (the live `~/.headwork/rules/orchestrator.md` matches the built-in one):

| Rule | Now |
|---|---|
| Never edit project files; project work becomes a spawned task | Code: a dashboard ticket started there, analyzed or "Start now" (#370, `2026-12-07-start-now.md`); `headwork spawn` stays a CLI |
| What agents produce lives on the backlog item | Code: ticket outputs (`item_output_add`, `backlog output`), already in the worker rules |
| `Writes:` lines and `brief_writable` | Code: the analyzer writes the brief; `[hooks] brief_writable` stays config; home fallback for reports (`2026-12-06-home-fallback-for-plans-and-reports.md`) |
| Model ladder, Opus retry | Code: the flag table (`core::flags`, #367) and `[models.by_kind]`; the Opus retry is a rung of the failure ladder (#371) |
| board, log, close, force-close | Dashboard task actions (#374, `2026-12-07-dashboard-task-actions.md`) and the CLI |
| `clean` | Dashboard Clean (dry run first) and `headwork clean` |
| `reap` | Tick stage `reap` (#481, `2026-12-07-reap-as-tick-stage.md`) and dashboard Reap |
| `tick --install` only after an `Allow` | Unchanged: the user's CLI; the worker rules keep the line |
| How to ask the user; never answer a worker's ask | Retired with the role; workers have their own ask rules and nobody relays |
| Tick-raised asks: ask, pass on the pick with `answer` | Dashboard Answer button (#374) and `headwork answer` |
| Recap before a restart | Retired: park and resume skip the orchestrator |
| Publishing through `--allow-ask` | Code: allowed commands as a ticket field only the user sets (#381, `2026-12-07-start-holds.md`) |
| Hard rules enforced or logged | Retired with the role; the worker rules carry the line |
| Flags only on the user's words; typed flag changes | Code: item plans and the flag table (#367); the typed words are handled by the prompt hook |
| Dispatching: one request, one task | Dashboard tickets (#370) |
| `item_show`, `status` | MCP `item_show` for workers; `headwork status` and the dashboard board |
| Tell the user when a task finishes or fails | Notifier: failures push (`task-failed`, #371); successes in the digest's "merged for you" |
| Leads start and drop their parts; finished is not closed | Code: `part_spawn`, close when clean and `ask_close` |
| `after` is one task, no fan-in | Code: item dependencies started by the item runner (#516, `2026-12-08-start-dependencies.md`) |
| Backlog in the store; add, analyze, start on the user's word | Dashboard Add, Analyze, Start, edit (#370, #375) |
| `backlog refine due`: spawn the refine explorer | Tick stage `refine` applies the safe kinds daily while `[backlog] refine` is on; the rest is a ticket the user starts |
| Grooming and planning skills | Mechanical part in code (`ops::groom`, night candidates); judgement is a groom explorer ticket (#380, `2026-12-07-grooming-split.md`) |
| After a resume read `## Backlog`, respawn on the user's word | The resume summary in the dashboard (`GET /api/machine`, #374); Retry per item |

`~/.headwork/rules/added.md` (rules added with `rule_add`; `orchestrator`-scoped ones reach only an orchestrator
session, so they are inert while it is off, and #383 retires them with it):

| Rule | Now |
|---|---|
| (me-sim) One agent per scene, a lead's parts too | Stays: a me-sim worker rule; its spawn side is code (below) |
| (orchestrator) Do not spawn a me-sim task for a scene a live agent owns | Code: the scene start hold (#381) |
| (orchestrator) A Good video ends at a merge with publish metadata; queueing is the user's click | Retired: nothing spawns publish tasks unasked; a by-hand queue add is a ticket with allowed commands only the user sets (#381) |
| (me-sim) Not "ready in the dashboard" before the pipeline lists it; no pro render beside a dashboard one | Stays: a me-sim worker rule |
| (orchestrator) 2026-11-29 night choices: run the idea-flow chain, close finished confirm leads, start #126 and #214, no new scene tasks | Code: dependents start by the item runner on the user's go (#516); clean leads close themselves and merged tasks close after the grace; the rest were one-off choices, now past |
| (orchestrator) Backfill explorers' open questions | Code: explorers and analyzers ask themselves (rule `explore-questions-unasked`); the backfill is retired |
