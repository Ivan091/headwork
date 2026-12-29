# 2026-12-20: In progress slots per project, under the machine total

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Item #925. One long car-training run in me-sim held one of the five global In progress places, so headwork items queued behind unrelated work. Two options were weighed.

- **(a) A limit per project, the total kept as the machine cap.** A project cannot take more than its share, so a long task in one project never starves another, and the total still bounds sessions.
- **(b) No slot limit, the `cpu` and `gpu` gates as the only throttle.** The gates guard only the heavy commands (builds, tests, training), not a session. A session that only edits and thinks holds no gate, so ten sessions would run at once and spend tokens ten at a time; the usage windows and `[watch] many_sessions` would be the only brake, and the user would see a Needs you column fill faster than they can answer.

**Chosen: (a).** The GPU gate is unchanged: it serialises GPU jobs whatever the slots say. Token and cost impact stays bounded by `per project x projects`, never above the total. The Needs you limit and the Todo (backlog) column are untouched: Needs you still stops every runner's pull at its limit, and Todo has no limit.

What changed:

- `[dispatch] max_in_progress_per_project` (default 3, 0 turns it off) bounds the plain items and epic children a project holds In progress, counted as the column limit counts them (waiting, parked and analysis cards hold no place).
- The total is the existing In progress column limit: `headwork limit set in_progress <n>` raises it, `limit clear in_progress` removes it.
- The item runner and the epic runner pass the per-project limit to `Store::claim_item_within` and `Store::claim_epic_child_within`; the check runs in the claim's immediate transaction, before the total. A refused candidate is skipped and the pass goes on to other projects' candidates. Analyzers stay bounded by `max_analyzers`.
- `headwork board` prints `per project 3 (headwork 2, me-sim 1)` under the limits line; `board --json` carries `limits.per_project` with `limit` and `projects`.

A new key with a default needs no migration note.
