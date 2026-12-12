# worker-dash-write: what the rule reads

Superseded by `2026-12-12-dashboard-removed.md`: the web dashboard was removed.

Extended by `2026-12-04-dashboard-token-persists.md`: the rule also refuses a worker's `headwork dash` over the user's home.

- The rule refuses a worker's or explorer's Bash command line that holds a path whose last segment is `dash-token-` and a
  port, glob or variable (redirects and substitutions included, since it reads the raw line), and a command that names a
  write route of a loopback URL or sets the `X-Headwork-Token` header. Search patterns and prose (`rg dash-token-`, a
  commit message) do not match.
- No HTTP method is read: a write route takes no other, so `curl -f`, `-o output.json` and query text cannot mislead it.
  The reads (`/api/graph`, `/api/items/4`, `/api/items/4/analysis`) are not write routes.
- The header and file prefix constants live in `headwork-core` and the binary re-exports them; the route table is
  mirrored from `WritePath::of`, and `the_guards_write_routes_are_the_servers` in `crates/headwork/tests/dash_write.rs`
  fails when they differ.
- The Read tool and PowerShell calls reach the rule too (backlog #280): `plugin/hooks/hooks.json` adds `PowerShell|Read` to the
  `PreToolUse` matcher; a Read of a token file's path and a PowerShell line that names a token file, a write route or the
  header (`=` accepted after the name, for `@{'X-Headwork-Token'='..'}`) are denied. Still shadow: the rule is not in
  `enforce_rules` (enforcement is #354).
- Left open and documented: runtime-built URLs and script files.
