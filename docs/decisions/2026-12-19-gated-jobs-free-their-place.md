# 2026-12-19: a session that only runs gated jobs gives up its In progress place

Item 897. The In progress limit (5, machine-wide) counted a `working` session whose only work was a registered job under a
gate (`cpu` or `gpu`), so one 3-day car-training run (me-sim #861) held a place for days while the gate already bounded that work.

## The change

A session whose newest task is `working`, `in_review` or `merged` and that is quiet at its prompt, with every running registered
job holding a gate class and no live part, background work or shell of its own (`WaitFacts::runs_only_gated_jobs`), gets the
same `sessions.idle_since` mark an idle in-review waiter gets (`Run::free_gated_slot` in the `stuck` stage, after the same
two-look screen check). `session_waiting_sql`, `LiveTask::waits` and the board's count already read that mark for these three
states, so the claim bound and the board agree without a new query. A job without a gate class keeps the place. No finding is
raised. The mark clears on the session's next hook event, or at the next `stuck` look after the last gated job ends; the column may then read over its limit, which is allowed.

## Kept as decided at the grill

One machine-wide In progress limit of 5 (the gates meter heavy commands; the limit paces the runners and bounds the usage
window). Per-project caps are postponed. The Needs you limit stays machine-wide. Review parts keep their lead's place.

## Figures (read 2026-12-19, before the change)

- Items merged, `headwork numbers` figure (a), all projects: 119 in 2026-W51 (target: at least 125 a week in the 30 days after the merge).
- `wip-full` events in the last 7 days: 46 (38 In progress, 8 Needs you).
- Registered gated jobs started in the last 7 days: 28, 637 hours of running time in all, an upper bound of the place-hours gated-only sessions held (jobs overlap and some sessions also did other work).

Per-project caps are built only if cross-project `wip-full` stretches (the waiting item's project held no counted place) stay above about one a day for 30 days after this change.
