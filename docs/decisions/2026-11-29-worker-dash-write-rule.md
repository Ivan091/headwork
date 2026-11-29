# worker-dash-write: what the rule reads

- The rule refuses a worker's or explorer's Bash command line that holds a path whose last segment is `dash-token-` and a
  port, glob or variable (redirects and substitutions included, since it reads the raw line), and a command that names a
  write route of a loopback URL or sets the `X-Headwork-Token` header. Search patterns and prose (`rg dash-token-`, a
  commit message) do not match.
- No HTTP method is read: a write route takes no other, so `curl -f`, `-o output.json` and query text cannot mislead it.
  The reads (`/api/graph`, `/api/items/4`, `/api/items/4/analysis`) are not write routes.
- The header and file prefix constants live in `headwork-core` and the binary re-exports them; the route table is
  mirrored from `WritePath::of`, and `the_guards_write_routes_are_the_servers` in `crates/headwork/tests/dash_write.rs`
  fails when they differ.
- Left open and documented: runtime-built URLs, script files, the Read tool and PowerShell calls (the hook maps Bash only).
