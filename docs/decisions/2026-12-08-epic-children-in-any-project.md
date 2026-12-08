# 2026-12-08: An epic's children start in any project headwork runs

Backlog #512 (epic #521). It supersedes the rule of `2026-11-28-epic-runner.md` that a child starts only in the epic's project. `core::backlog::child_refusal` no longer refuses a child of another project than its epic's; it
refuses only a project headwork does not run and a kind that project refuses, so the epic runner, `plan_add` and `plan_edit`
share one rule. The runner reads the stage cap (`epic_max_parallel`, else `max_parallel`) from the child's project when it
claims it.

A child of another project (`EpicChild.foreign`) runs on its own repository's default branch: `part_start` gives it no base,
so it has no `## Branch` section, it never triggers the epic branch or its sync, `waits_reason` and `early_ready` skip it, and a
respawn needs no base. The epic branch and the integration child stay in the epic's project.

The user's `backlog start` and the dashboard Start spawn an epic child the runner skipped (`child_refusal` refuses it, an agent
owns it) from its stored plan; a child the runner would start still waits for it.
