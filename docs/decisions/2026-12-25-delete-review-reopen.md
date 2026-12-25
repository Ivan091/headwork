# 2026-12-25: `review reopen` is deleted

The user accepted the deletion (proposal 9 of #1009, backlog #1025). The command was never used: 0 `review-reopen` events
and 0 of 3,837 `review-finding` events by the user. The command, the `review_reopen` tool, its write action and the review
trigger `reopen` are gone; `review drop` and `review end` are unchanged, and a finished review takes no trigger.

There is no store migration. The resolution `user-kept` and everything that reads it stay, since the schema allows it and
old rows may hold it. The digest's `Decided for you` lines name `headwork review drop` for a kept finding and no command for
an accepted one.

Supersedes `2026-12-02-review-reopen.md` and `2026-12-02-dashboard-reopen-finding.md`.
