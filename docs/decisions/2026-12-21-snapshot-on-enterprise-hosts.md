# 2026-12-21: the pull_requests snapshot reads GitHub Enterprise repositories too

Items 123 and 125. Amends `2026-12-19-targeted-pull-request-snapshot.md`, which left every host but github.com to
`gh pr view`: on the box Mac 9 of the 11 spawns of the `pull_requests` stage were one `gh pr view` per Box pull request.

- **Key.** The snapshot is keyed by lowercase `host/owner/name`, so two hosts with the same `owner/name` never share an
  entry. `pr_by_url` takes the key from the URL, `pr_for_branch` from the `origin` remote of the directory
  (`git@host:o/r.git`, `ssh://` and `https://` forms).
- **Call.** `prefetch_prs` groups the URLs by host and repository and sends the same aliased query, 25 numbers to a
  chunk, with `gh api graphql --hostname <host>` (no `--hostname` for github.com). GitHub Enterprise Server supports
  `pullRequest(number:)`, `commits(last: 1)` and `statusCheckRollup` in its GraphQL schema.
- **Fallback.** Unchanged: a URL the snapshot does not hold and any repository with a failed chunk are a `gh pr view`.
- **Tests.** URL grouping by host (a GHE URL is batched, hosts do not merge), remote key forms, one call per host with
  `--hostname` only on the enterprise one, and the failed chunk (existing) stay in `crates/adapters/src/git.rs`.
