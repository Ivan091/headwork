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
  dashboard carry what they said. `tick` tells only the user (`tell_user`).
- A worker reports through `item_output_add` and `report`; a lead proposes backlog items with `backlog_add`. The rule
  placeholder `{parent}` names a part's lead.
- The keys `[orchestrator]`, `hooks.orchestrator_writable` and `hooks.orchestrator_repos` are retired keys (ignored with
  one warning); `migrations/2026-12-08-remove-orchestrator.toml` asks the user to delete them and the orphaned
  `~/.headwork/rules/orchestrator.md`.
- Install notices (plugin files changed, store migrated) and the migrations-pending announcement went with the orchestrator
  on purpose. Only `update-failed` notifies; pending migration notes show in `headwork doctor`, the digest and the dashboard.
