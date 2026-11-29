# 2026-11-29: a dead reviewer part is replaced once, then its review ends `failed`

Review 83 stayed `running` for 13.5 hours after its reviewer part failed at launch, and its lead's `done` waited on it
(backlog item 264). The tick stage `reviews` now replaces a dead or silent reviewer part once and fails the review the
second time (`docs/review-flows.md`, section 15).

A new state `failed` instead of reusing `cancelled`: `cancelled` means someone chose to end the review (the lead closed,
the user dropped the part), `failed` means headwork could not keep it alive, and the digest, the finding and the
lead's message tell the two apart. Both are not open, so the lead's `done` passes. The one automatic respawn is not a
user start: the user ordered this review, the replacement continues it with the same state, round, nodes and findings, so
it skips the `review-unrequested` check; a second respawn would hide a persistent fault (a broken launcher, a missing
model), so after one the user decides. A part that is `queued`, `spawning`, `parking` or `parked` never counts as
silent, since queue waits and parks are legitimate and must not cost a review its reviewer. The stall window
(`[reviews] stall_after_min`, 30; 0 off) measures from the review's last node or event, and an `interrupted` part must
also have been interrupted that long, so a reboot without a park does not spend the only respawn before resume brings the
original back. Only a `failed` part is dead: a dropped, closing or closed one is the close path's, which cancels its
review, and a tick between a drop and its close must not respawn a part the user dropped. The replacement's scope is
built by the round start's own `target_of`, so a narrowed later round reviews only the fix commits. A silent part is respawned only under `[hooks] enforce`, because replacing it closes a pane; a dead one is
corrective bookkeeping, like a spawn timeout, and runs in shadow mode too.

Migration 0036 rebuilds `reviews` because SQLite cannot change a CHECK. `PRAGMA defer_foreign_keys = ON` does not help
here: dropping the table counts a violation for every child row, and a rename does not clear the count, so the commit
fails (the migration runs in one transaction, where `foreign_keys` cannot be switched off). The migration instead moves
`review_nodes` and `review_findings` into plain copies, rebuilds `reviews`, and puts the rows back; a store test keeps a
review with nodes and findings across it and checks `foreign_key_check`.
