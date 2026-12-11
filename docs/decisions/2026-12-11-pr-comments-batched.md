# 2026-12-11: PR comments are listed, then read in batches

Backlog #641 (epic #639). `tick.log` showed every full pass at ~1,280 spawns and 10-13 minutes: the `pr_comments` stage
made three `gh api graphql` calls (comments, reviews, review threads) for each of the 423 pull requests in its window.

This supersedes two parts of `2026-12-09-pr-comments-polling.md`: "one GraphQL call each" and "keeps the calls
proportional to the open work". The machine merges about 30 pull requests a day, so a 14 day window is ~400 pull
requests, and 73 rows stuck `open` (their tasks closed) and 55 rows with no date were read on every pass forever.

- **List, then read.** One listing per repository (`pullRequests` ordered by `UPDATED_AT` descending, 100 a page) says
  which pull requests changed; only those are read, up to 20 to one aliased query. A full pass over an unchanged window
  costs the listings alone: one page per repository per 100 pull requests back to the oldest stamp.
- **Stamp.** `prs.comments_updated_at` holds the host's `updatedAt` at the last successful read, taken from the batched
  read itself (so a comment that lands between listing and read is not skipped), and is set after success only.
  A listing reaches back to the oldest stamp of the window; while a window row has no stamp it is unbounded (capped at 50
  pages) so that such a row is found, settled or read once.
- **Settle.** A row of a closed task whose state, merge time or date differs from the host's is updated from the listing,
  logged as `pr-state-settled`, without a task transition or a finding. A pull request that is over gets its merge or close
  time as the time the window counts from (`checked_at` for one closed without a merge), so it leaves the window.
- **Backstop.** The pull requests of live tasks are read on every full pass whatever their stamp, and the whole window once
  a day, batched, because a change that does not move `updatedAt` (a thread resolved by hand) would otherwise be missed.
  `machine.pr_window_read_at` keeps the day's mark and is set only after a pass without a failure.
- **Fallback.** A pull request whose comments, reviews, threads or thread comments need a second page comes back without
  comments from the batch and is read with the paged `pr_comments(url)`, for that pull request alone. An alias the host
  cannot resolve (null, with `gh` exiting 1) leaves the rest of the batch intact and takes the same fallback, whose error
  names that pull request.
- **Node limit.** A batch of 20 asks for 20 x (100 + 100 + 100 + 100 x 100) = 206,000 possible nodes, under GitHub's
  500,000; 100 pull requests in one query would exceed it, which is why the batch is 20.

## What moves `updatedAt`

Checked on 2026-12-11 with read-only `gh api graphql` queries against the user's own repositories (nothing was posted).
In the 19 pull requests sampled in `Ivan091/headwork` and the 30 most recently updated in each of `headwork`, `me-sim` and
`me-studio`, no conversation comment, review or thread reply was newer than its pull request's `updatedAt` (10 pull requests
had conversation comments). None of those repositories has a review or a review-thread reply to sample, so only the
conversation comment was observed directly; that a review and a thread reply move `updatedAt` rests on GitHub's own
definition of the field and was not confirmed here, which is one more reason for the live-task read and the daily re-read.
Also seen: on 2026-12-11 at 14:21 UTC every recently merged pull request got a new `updatedAt` (something touched them all),
which costs one read of each and is harmless.
