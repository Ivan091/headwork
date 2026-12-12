# 2026-12-09: PR comments are polled, and the loop guard is a marker plus own ids

Partly superseded by `2026-12-11-pr-comments-batched.md`: one call per pull request and "proportional to the open work".

Epic #501 (#535). The tick reads the comments of every task's pull request with one GraphQL call each; there is no
webhook, because headwork runs on a laptop behind the tailnet and has no public endpoint, and the tick already visits
every open pull request every five minutes. A comment is seen at most one tick late.

The user and the agents share one GitHub login, so the author alone cannot tell them apart. A comment counts only when
it carries no `<!-- headwork:agent -->` marker (every reply an agent posts through headwork ends with it) and its id was
not stored as own when headwork posted it. The marker alone fails when the reply is edited; the own id alone fails for a
comment posted before the id was recorded; together they hold unless an agent posts with raw `gh`, which a later guard
rule refuses. Bots (`[bot]`) and logins outside `[pr_comments] users` never count. Every comment is stored anyway, with
the reason it was skipped, so the loop guard can be audited.

Merged and closed pull requests stay polled for `[pr_comments] after_merge_days` (14), counted from `merged_at`, so a
comment left after the merge is still seen; a closed pull request has no close time in the store, so its last look
stands in. A pull request past the window is not asked about again, which keeps the calls proportional to the open work.

Each list of a pull request is read to its first 100; paging is left out until a pull request needs it. A new column
`pr_comments.skipped` carries the not-counting reason instead of a boolean, and `machine.gh_login` caches the signed-in
login in the store, not the home, so a store copy restored elsewhere asks again only when it has no login.
