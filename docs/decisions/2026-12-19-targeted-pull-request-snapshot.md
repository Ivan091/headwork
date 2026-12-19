# 2026-12-19: the pull_requests snapshot reads exactly the tasks' pull requests

Item 880. Supersedes the "Pull requests" paragraph of `2026-12-09-spawn-budget.md`. `Gh::listed` asked `gh pr list --state
all --limit 100` with `statusCheckRollup` for each repository: 2.8 s for headwork, 2.4 s for me-sim, 7.5 s median for the
stage, to answer about a handful of pull requests (the same list without checks takes 0.7 s, 10 pull requests with checks
0.9 s).

- **Told, then read.** The stage starts with `GitHost::prefetch_prs(urls)`: the recorded pull requests, not merged yet, of
  the tasks it looks up (working, in review, merged, interrupted) and of the dependencies that wait for a merge
  (`Run::pr_urls_to_look_up`). `Gh::snapshotting()` reads them in one aliased GraphQL query per github.com repository
  (`p<number>: pullRequest(number: N)`, up to 25 to a query), with the fields of `PR_FIELDS`: the check rollup comes from
  `commits(last: 1)`, `statusCheckRollup`, `contexts(first: 100)`, as `gh pr list` asks for it. The default method of a
  host without a snapshot, and the fake host, only record the call.
- **What the snapshot answers.** `pr_by_url` answers a URL it holds. `pr_for_branch` answers only an open pull request of
  that branch it holds, since a snapshot of known numbers cannot say a branch has none; every other branch, a branch with
  no recorded pull request included, is a `gh pr view` as it was when a list was cut at its limit. A URL it does not hold,
  another host, a repository whose read failed (kept as none) and a pull request the host cannot resolve are a `gh pr
  view` too, so an unresolvable URL still fails loudly.
- **No lazy listing.** A repository nobody told the snapshot of is no longer listed on first use.
- **Watch.** A task working without a recorded pull request now costs one `gh pr view` a pass where the old list answered
  it for free; the `pull_requests` spawns in the `tick-pass` line show whether that outweighs the saved 2.5 s a
  repository.
