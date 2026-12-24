# Stall notices that need an action wake the orchestrator (2026-11-30)

Superseded by `2026-12-24-one-tick-stage-for-quiet-workers.md`.

Backlog #303, from `notes/stuck-agents-analysis-2026-11-30.md` (P10): the orchestrator saw a tick notice only at its next prompt, so
an idle one handled stalls 3.8 to 4.8 h late, and a stall that held a chain overnight reached nobody.

- A `stuck` cause that needs an action is `StuckCause::needs_action`: a review never started, with findings the lead has not
  answered, finished or failed, a merged pull request, and a turn ended with nothing pending. `StuckVerdict.needs_action` stores it
  (`serde(default)`, so old findings read false).
- Informational causes (open ask, own job, background wait, live part, reviewer waiting on its lead, review under way) and a
  dependency wait keep their old behaviour: silent, told after `[watch] retell_after_h`.
- Delivery: the notice is typed into the live orchestrator's pane (`headwork: <task> looks stuck: ...`), which wakes it like a
  cross-session message, and also goes to the host notification. With no live orchestrator pane it is left as a tick notice for its
  next prompt. A changed cause is told once the finding stood 30 min, as before.
- Retell: `ESCALATED_RETELL_S` (1 h) for these causes, whatever `[watch] retell_after_h` says ("Still open: ..."). The fixed
  interval is deliberate: the analysis asks for 1 h instead of 6, and a stall that needs an action is not one to silence by config.
- The text and Enter are typed without an idle check, as a cross-session message lands: the same trade as `tell_lead`. A failed
  send or Enter falls back to the tick notice. The push needs `[machine] push` not `none`.
- Night: while `[night]` is active, a first notice (or a cause change) for a task that a not-yet-ended task waits on
  (`Store::blocks_dependents`, `depends_on`) is prefixed "Push to the user's phone:", the existing convention the orchestrator turns
  into a `PushNotification`. Retells carry no push, so one push per episode.
- A failed launch (`spawn-timeout`) already reaches the orchestrator as a tick notice; it is not changed here.
- No store migration.
