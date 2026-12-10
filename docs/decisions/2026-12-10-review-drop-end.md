# 2026-12-10: the user settles a stuck review with `review drop` and `review end`, CLI only

Both reuse `user-dropped` (no migration): `review drop` resolves unanswered findings of an open review as the user and lets the review move on through the existing `settle_open`; `review end` drops them all and finishes the review (`finish` from `delivered` or `rechecking`, `cancel` otherwise). `review reopen` now also takes a `user-dropped` finding back to `user-kept`, so a drop can be reversed.

The dashboard shows only decided findings and its writes need a console tool for each path (`ops/mcp_console.rs` parity), so the two actions are CLI only for now.
