# Drop epic integration branches

Date: 2026-12-10. Backlog items #572 (epic) and #575 (this change). Supersedes `2026-11-29-epic-integration-branch.md`,
`2026-11-30-integration-child-from-the-start.md` and `2026-12-10-epics-merge-to-master.md`.

## Decision

headwork has no epic integration branches. Every epic is plain: its parts merge into the default branch one by one, in
dependency order, and a part starts when its dependencies are done. #567's per-epic opt-in is not kept, there is no release
guard for half-done epics, releases stay by hand, and the explorer and the analyzer split an epic so that every part is safe
on master and the user-visible switch is wired last (`docs/backlog.md`, section 16).

## Numbers

- 213 pull requests went to master and 27 to epic branches; median time from open to merge was 29 versus 31 minutes.
- The branch's one gain, a dependent starting before its predecessor's review ends, was used 6 times (`epic-rebase-due`), all
  between 2026-11-30 and 2026-12-02, and never since.
- The costs were live: epics #501 and #540 each carried a `0059` migration and their part pull requests (#361, #385) were
  conflicting and failing; 14 `epic-*` branches were left on origin; epic migration holds lasted 10 to 11 hours.
- The feature was about 4,000 to 4,500 production lines and about 130 tests.

#573 and #574 moved the last two branch epics (#540, #501) to master first.

## What was removed

- Store: migration 0061 drops `task_bases`, its index `task_bases_by_epic`, `epic_branches` and `backlog_items.integration`;
  `store/src/integration.rs` and its queries in `backlog.rs`, `holds.rs`, `epics.rs`, `ticket.rs` and `error.rs`.
  Migrations 0035 and 0058 stay as released.
- Core: `backlog/integration.rs`, the guard rule `epic-merge-hold` and its scope, the integration facts and steps of the epic
  runner, `MoveVia::EarlyStart` and `MoveVia::EpicSync`, `NotRespawned::WaitsOnDependency`, the findings
  `epic-migration-second` and `epic-merged-early`, `[epics] integration_review`, `takes_integration` and
  `project.<name>.migrations` (it only fed the epic migration slot). The retired keys fail with a message
  (`RETIRED_KEYS`, `RETIRED_OVERLAY_KEYS`).
- Binary: the epic branch, integration child, sync, conflict and rebase code of the runner, `plan_integration`,
  `headwork epic integrate`, `backlog edit --integration`, the `integration` params of `backlog_add` and `analysis_split`,
  the tick stages `integration_parts`, `part_rebase`, `part_migration` and `part_merged_early`, `PartBase` and the part base
  of a review.
- Adapters: `ensure_remote_branch`, `remote_branch_exists`, `remote_git`, `sync_branch_with_default`, `merge_and_push` and
  `fallback_identity`; `fetch_origin`, `default_branch` and `origin_url` stay.

## What stays

The plain epic runner (claims, re-plans, the churn block, `max_parallel`, the stage caps, stale claims) and the per-project
one-migration start hold (`docs/backlog.md`, section 22).

Left in place on purpose, because other code still uses them and removing them is a separate change: the `{base}` template
variable and `TaskVars.base` (always the default `HEAD` now), the worktree-with-a-base code of the adapters, and the helpers
`added_files` / `branch_added_files` and the `checks_within` call of the git host.

## Risks accepted

A half-done epic can reach master between two parts. The guard is the split advice, the dependency order and the by-hand
release; `headwork update --to <tag>` rolls back a bad release.
