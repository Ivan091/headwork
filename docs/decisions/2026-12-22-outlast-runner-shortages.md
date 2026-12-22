# 2026-12-22: the gate outlasts a macOS runner shortage

On 2026-12-22 gate run 51082198330 got no macOS runner on three attempts within one hour, the watcher stopped there and the
release was refused. `master-red` also took shortages for a broken master, because the summary job `gate` failed too
(issues #475, #479, #493, #502, #508, #533, #630). This replaces the limits of `2026-12-03-rerun-unacquired-jobs.md`;
the behaviour is in `docs/operations.md`, "Runner shortages".

- One classifier (`scripts/run-class.jq`) for the watcher, `master-red` and the release. It leaves out the summary job
  `gate` only when `gate` had a runner, so a run where only `gate` itself got none is still re-run.
- Only a run where every ended job got no runner is re-run; a job that really failed stays visible.
- After two quick re-runs, hourly ones through an environment with a 45 minute wait timer, for master's tip only, up to
  attempt 12 (about 9 hours). A schedule started 5 to 7 hours late here, and a sleeping job holds a runner.
- The release still needs a green full gate run; only its refusal says more.

The environment is a repository setting, set once:
`gh api -X PUT repos/Ivan091/headwork/environments/unacquired-retry -F wait_timer=45`. GitHub creates a missing environment
without a timer, so the delayed job refuses to re-run when fewer than 40 minutes passed since the attempt ended.

Costs: each wait adds an entry to the Deployments list, and a release whose other build was cancelled by fail-fast counts
as `mixed` and needs a hand re-run.
