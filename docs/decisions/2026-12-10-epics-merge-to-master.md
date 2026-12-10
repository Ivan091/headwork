Superseded by `2026-12-10-drop-epic-integration-branches.md`.

# Epics merge to master by default; the integration branch is a per-epic opt-in

Date: 2026-12-10. Backlog item #567. Replaces point 1 of `2026-11-29-epic-integration-branch.md` (every epic of a project that
takes an integration branch gets one) and the per-project mode of `2026-11-30-per-project-epic-mode.md`.

## Numbers

Since 2026-11-29, 213 merged pull requests went to master and 27 to epic branches. The branch's gain, a dependent starting
before its predecessor's review ends, was used 6 times, all between 2026-11-30 and 2026-12-02 (6 rebase events; 29 versus 31
minutes from start to merge). It costs one integration task per epic, epic migration holds of 10 to 11 hours, work that is
invisible on master until the integration child merges, and the rebase and migration-slot states.

## Decision

1. An epic is plain by default: its parts merge into the default branch one by one, with no epic branch and no integration child.
   The per-project one-migration rule (`start_hold`) holds two plain-epic children that both plan a migration.
2. An epic runs on an integration branch only when it opts in: `backlog_items.integration` (migration 0058, epics only).
   The migration sets it for every epic that already has an `epic_branches` row (#501, #540), which finish on their branch.
3. Who sets it: the analyzer (`analysis_split` with `integration`), the explorer that adds an epic (`backlog_add` with `epic` and
   `integration`), the epic's own explorer (`plan_integration`), and the user (`backlog edit <epic> --integration on|off`, the
   console's `backlog_edit`, the dashboard's edit). One store guard, `Store::set_epic_integration`, serves all of them.
4. The mode is fixed at the first part start: the guard refuses a change once the epic has a branch or a started part, and on an
   item that is not an epic. Setting the value the epic already has is not a change.
5. An epic in progress with no branch and no started part when this ships becomes plain; an analyzer or the user can still opt it
   in before its first part starts.
6. `becomes_integration`: an epic with a branch is an integration epic whatever its flag; one without is one only when opted in,
   its project takes an integration branch and no part started; an epic whose part started without a branch never becomes one.
7. The rules tell explorers and analyzers to opt in only for a large change that cannot land piece by piece (a half-done state
   would break master or the running headwork).

## Consequences

`EpicsConfig::integration` and `integration_for` are removed; the retired-key entries stay. The guard (`epic_merge_facts`), the
tick (`integration_parts`) and the start hold (`item_held`) already keyed on the branch row, so they need no new behaviour: a
plain epic never reaches them. The flag is read into `BacklogItem.integration` (and `ItemView`) rather than through a separate
accessor, so `item_show`, the ticket page and the dashboard lane show it. A plain epic's half-done state lands on master;
releases are by hand, so it ships only if the user releases mid-epic.
