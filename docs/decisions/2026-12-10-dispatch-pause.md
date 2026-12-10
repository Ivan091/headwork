# 2026-12-10: the dispatch pause is a stored switch on the machine row, gated in `check_start` and `admit`

While dispatch is paused nothing moves new work to in progress and nothing brings back stopped work; live tasks, their
parts, reviews and jobs go on (#554, from the analysis of #555). It is not a `MachineMode`: the mode means park and
resume progress, a pause must survive both, and a mode would stop the tick's recovery stages. The switch is three
columns on the `machine` row (migration 0057) and a `dispatch_override` flag on `tasks`.

Choices taken: the start guard checks the machine mode first (a parked machine keeps its own refusal), then the pause,
before holds, dependencies and caps; a part of a live task (`DispatchGate::PausedButPart`) and a task the user started
with `--despite-pause` (`Overridden`, stored on the task so the pump lets it start later) pass. The override travels
on the store handle of the one command (`Store::allow_despite_pause`), set by the global `--despite-pause` flag or the
dashboard's `X-Headwork-Despite-Pause` header after its confirm, so no spawn request carries it. The refusal of a user
start comes from one check at the command entry (`ops::dispatch::refuse_while_paused`) and, as a net, from `admit`.
A resume under a pause restores Parked tasks and their jobs, leaves Interrupted tasks and skips the backlog settle; an
analyzer's Go records the go and starts nothing. `headwork backlog start` of a user's own item is refused as well,
since the command cannot tell the two before the item is read. The finding `dispatch-paused-long` stands after 7 days.

Recorded after the review: an interrupted part of a live lead stays down during a pause like any interrupted task, because
the rule is that nothing that stopped comes back until dispatch runs or the user resumes it by hand with
`headwork resume --despite-pause`; only new parts of live tasks start. The override on the store handle is set once per
command by the CLI flag or the dashboard header, and a command that starts work creates the task it names, so every task
it creates is the user's own start. The finding's days are `PAUSE_FINDING_DAYS` (7), and `dispatch` joins the guard's
admin commands, so a worker session cannot run it. A resume under a pause still lists and blocks items with no live
task, but respawns lost items only after dispatch runs again, by the next `headwork resume`.
