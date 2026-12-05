# Release notes (draft)

Draft for the release after `v0.1.190`: pull requests #221 to #276 merged to `master` since the tag. Hand-written because the
installed `headwork` has no `release-notes` command yet (#272); regenerate with `headwork release-notes v0.1.190 --to origin/master`
once it is installed and compare.

## Features

- Release only by hand; the release workflow builds without the test suite (#223, #232).
- `headwork restart`: one command parks, stops the tick and dash, names what holds a task folder and resumes (#226, #230).
- `[notify] push = failures`: other tick findings go to the digest only (#228).
- Backlog items have a short title and a `merge` plan field carried into epic children (#238, #240).
- Default merge mode configurable per project and kind; `merge auto` stands at review level 3 unless the pull request deletes
  files (#231, #243).
- Ticket view in the dashboard: every written output is stored at done, with a read-only text route, a detail panel with a
  Markdown viewer, cards cut to seven fields, and `backlog show` following the panel (#229, #237, #242, #255, #257).
- Done epics hidden from the kanban epic view (#221).
- Built-in price table for current models; config only overrides (#245).
- Valid values listed in CLI errors, help and MCP enums (#249).
- The SessionStart hint carries the exact ToolSearch select query (#248).
- Analyzer grill with a Go/Park/Drop pick; the item starts after the user's Go (#256, #270).
- Failure retry ladder in the tick, and the ticket report as close condition (#263).
- Daily store copies in a configurable folder, and `headwork restore` (#261, #264).
- One code table for unplanned flags, plus plan close and effort on items; slimmer spawn surface (`decided_by`, `reason`, `keep`,
  `main`, `mode` dropped) (#265, #267).
- Dashboard over Tailscale: `headwork dash --tailnet`, a token kept across restarts, `--rotate-token` (#266, #268).
- Project and machine config keys detected from the repository and machine; retired keys stripped at load with one warning
  (#246, #262, #269).
- One board JSON shared by CLI and MCP, with a parity table (#271).
- Guard modes set in code, `enforce_rules` retired (#274).
- Generated `docs/reference.md`, checked by `check.sh` and `config show --defaults` (#275).
- Release notes generated from delivered backlog items (#272).
- Windows builds link with rust-lld (#258).

## Fixes

- A merged lead whose planned review never started closes itself; a planned review that cannot start falls back by itself
  (#224, #235).
- Guard: lease pushes allowed to the branch checked out in the task's own folder (#225); `gh pr merge` refused on a merge-ask
  task before the Review answer (#236); the role is taken from the store and `worker-admin` enforced against role forgery (#276).
- Subagent hand-backs count as notices, so review-unfinished sees background work (#241).
- Symlinked output files and folders refused (#239).
- Dashboard board cards sized to their column so zoom no longer overlaps them (#247).
- A failed store restore rolls back, older copies are accepted (#264).

## Internal

- Dead config keys, merge default keys and tuning knobs retired or turned into constants (#244, #251, #253).
- Worker tool descriptions and schemas trimmed with a byte budget (#252).
- Rules text size check against the hook limit; fewer stops in leads' and workers' rules (#233, #273).
- Grooming skill rewritten; planning and backlog docs aligned (#254, #259, #260).
- MCP-server-stays decision recorded (#250).
- Test-suite speedups and new tests (#227, #234).

## Migration notes

Added since `v0.1.190`:

| Note | Who applies it |
|---|---|
| `2026-12-04-store-backup-dir`: set `backup_dir` under `[machine]`, then `headwork config sync` | Every machine that runs the store; user step |
| `2026-12-04-retire-rules-dir`: backs up `~/.headwork/rules` and removes frozen built-in role copies (`scripts/retire-rules-dir.sh`) | Every machine; agent step |
| `2026-12-04-dashboard-over-tailscale`: set up `tailscale serve --bg 8740` | Only the machine whose dashboard the phone reaches; mark skipped elsewhere; user steps |

## Breaking or retired

- `machine.rules_dir`, `machine.remote_control`, `machine.resume_after_crash`, `[models]`, project models, `enforce_rules` and the
  `decided_by`, `reason`, `keep`, `main`, `mode` spawn parameters are retired (#267, #269, #274).
