# Review yield record (#845)

Store migration 0069 adds `review_yield`, one row per review: its level, the state of its pull request's checks when it
started (`green`, `red`, `pending`, `none`), the fresh tokens its reviewer part spent, findings by severity and the
important findings fixed. `headwork review yield [--since] [--json]` sums it per level and lists every review.

- The row is made when the review moves from `requested` to `running` and filled when it ends; a review cancelled before
  it started gets a row at its end with the checks state unknown. A reopened review loses its end time until it ends again.
- The checks state is the stored `prs.checks_state` of the task's newest pull request (an open one first), as the tick last
  read it; a task with no pull request yet, or one with no checks, reads `none`.
- Reviews that ran before the migration are backfilled from their findings and usage, marked `backfilled`, with the checks
  state unknown (the store never kept it). Their tokens count only the current reviewer part, so a respawned review reads low.
- "Fixed" is the definition that makes another round due: an important finding resolved `fixed` or `fix-accepted`.
- No review runs differently; this is measurement for the cut of #855.
