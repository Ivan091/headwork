# 2027-01-01: an analysis with nothing left to decide closes its item (backlog #1150)

Amends `2026-12-21-accepted-reject-done.md`. A `reject` takes a structured reason, never read from the summary:
`done_by` (the evidence) ends the item `done`, `duplicate_of` cancels it with a link, neither is advice against the work
and waits in Review. Five finished rejects with nothing to decide filled Needs you and stopped every new pull; the limit
stays as it was.

A duplicate's open dependants move to the other item rather than being unblocked early or left `dep_cancelled`. A reopened
duplicate does not get them back. The user's Go, Park or Drop and a park request win over a reason.

A Park or Drop also counts from a question the analyzer worded itself, only when it is single-select, names `#<id>` and no other `#N` (nor as a pull request), offers
both `Park` and `Drop`, and is answered with exactly one of them: #1101's `Drop` was stored but not read, because only a
question headed `Go` picked. Park counts too, so a reason never closes an item the user parked.
