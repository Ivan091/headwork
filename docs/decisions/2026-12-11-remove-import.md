# Remove `headwork import`

Date: 2026-12-11. Part 3 of epic #604.

`headwork import` adopted the workers, projects and worktrees of the old orchestrate scripts and read
`~/.claude/skills/orchestrate/projects.conf`. The orchestrator was removed on 2026-12-08
(`migrations/2026-12-08-remove-orchestrator.toml`), so the file no longer exists and nothing calls the command: not
`doctor`, `install` or the dashboard.

The command, `ops::import`, `Store::adopt_task` and `AdoptTask`, the `import` guard name and the import tests are
removed. `backlog import` is a different command and stays. Earlier decision records that mention import stay as they
were.
