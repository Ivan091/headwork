# Comments deleted on GitHub or in a resolved thread stop holding the worker (2026-12-17)

Backlog #110. On gbox-cdc-dataflow-job PR #128 a comment was deleted on GitHub; its row kept no `answered_at`, so the Stop gate, `done` and `merge-auto-comment` held the worker for good, and `pr_reply` failed on the missing node.

## Decisions (accepted by the user)

1. A counting, unanswered comment missing from a complete, successful tick read of its pull request is marked `gone` and stops holding. A later read that sees it restores it. The tick's existing read is used: no extra `gh` calls. A failed read changes nothing; headwork's own placeholder rows are never touched.
2. New nullable columns `pr_comments.dismissed` (`gone`, `resolved`, `user`) and `dismissed_at` (migration 0068), not a reuse of `skipped`: a dismissed comment is still the user's and still listed, only no longer open. Every hold, delivery, relaunch, orphan and digest query leaves dismissed rows out.
3. `pr_reply` re-reads the pull request when its post fails. A comment found gone is marked gone and the call succeeds ("deleted on GitHub, nothing to answer"); otherwise the original error stands. A dismissed comment is refused.
4. Only the user dismisses by hand: `headwork comment dismiss <id>... --note N`, with `headwork comment list`. `comment` is an admin command, so workers are refused; there is no worker tool.
5. A resolved thread releases its unanswered comments (`resolved`); unresolving restores them. Outdated threads keep counting. A `user` dismissal is never cleared by the tick.
6. `pr-comment-raw` moves from `Log` to `Enforce`: a raw `gh api` reply is refused instead of being read as a new comment of the user's. The would-deny log had 4 hits in 14 days, all correct `resolveReviewThread` refusals.

## Taken without asking

- A comment first seen in an already resolved thread is released at once.
- `comment list` is refused to workers too (the whole `comment` command is admin); the console and desk may run `comment list`.
- Migration tests that rewind `user_version` also drop the two new columns, since `ALTER TABLE ADD COLUMN` does not rerun.
