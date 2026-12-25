# 2026-12-08: The orchestrator session is removed

Backlog #383 (epic #223, child C10). After C9 ran with `[orchestrator] enabled = false`, the orchestrator has nothing
left to do, so the code, rules, skills and docs that name it are deleted. It lands only with the next hand-made release.

- Removed: `Role::Orchestrator` and its alias `root`, `Actor::Orchestrator`, `UsageRole::Orchestrator`,
  `BacklogActor::Orchestrator`, the `orchestrator` subcommand and `launch_orchestrator`, the guard rows (`OrchestratorEdit`,
  `OrchestratorGit`, `OrchestratorBuild`, `OrchestratorDelivery`, `hooks.orchestrator_writable`, `orchestrator_repos`),
  `rules/orchestrator.md`, the plugin skills `grooming` and `planning`, the orchestrator-only MCP tools, the park and resume
  orchestrator paths (`park --keep-orchestrator`, `--close-orchestrator`, `--after`), the graph node and report edges,
  `ORCHESTRATOR_ADDRESS` and `[orchestrator] enabled`.
- Old stored words stay readable: the words `orchestrator` and `root` parse as `User` (actors), `Worker` (roles),
  `Unmanaged` (usage roles). `Role` keeps its one variant `Worker`. The column `parks.orchestrator_session` and its
  migration stay; no destructive schema change.
- The `update.json` notices and the digest injected at session start went with the orchestrator: the notifier and the
  dashboard carry what they said. `tick` tells only the user (`notify_finding`).
- A worker reports through `item_output_add` and `report`; a lead proposes backlog items with `backlog_add`. The rule
  placeholder `{parent}` names a part's lead.
- The keys `[orchestrator]`, `hooks.orchestrator_writable` and `hooks.orchestrator_repos` are retired keys (ignored with
  one warning); `migrations/2026-12-08-remove-orchestrator.toml` asks the user to delete them and the orphaned
  `~/.headwork/rules/orchestrator.md`.
- Install notices (plugin files changed, store migrated) and the migrations-pending announcement went with the orchestrator
  on purpose. Only `update-failed` notifies; pending migration notes show in `headwork doctor`, the digest and the dashboard.

## Known issue for the release notes

The change that removed the orchestrator (PR #340, ticket #383) was merged, but its task could not be closed by the
worker session, so the task stayed `in_review` and its review part stayed in `closing`:

- The installed `headwork` was 2026.12.3 (schema 50), while the live store `~/.headwork/state.db` was already at schema 54.
  Every command that opens the store, `headwork close <name>` included, refuses with "the database schema is version 54,
  newer than the 50 this headwork knows; update headwork", and the MCP `done` tool failed with
  `no such column: t.night_ok` (an old build reading a newer store).
- Cause: something migrated the live store with a build newer than the installed one (a dev build or an earlier release run
  against `~/.headwork`), and the installed binary was not updated afterwards.
- To fix after the release: install the new release (`headwork update`), then close task
  `headwork-e223-383-223-c10-remove-the` and its review part `headwork-e223-383-223-c10-remove-the-review` (`headwork close
  <name>`, or `close --force` while stuck in `closing`; the pull request is merged and no job runs). The report is already
  on ticket #383 (output 423).
- The release must carry the migration note `migrations/2026-12-08-remove-orchestrator.toml` (confirm step); until the
  release the orchestrator code still runs on every machine, as the deletion only takes effect with the next hand-made
  release.
- `headwork release-notes` prints only pull request titles and migration note titles, so copy this section into the body of
  the release by hand when dispatching `release.yml`.
