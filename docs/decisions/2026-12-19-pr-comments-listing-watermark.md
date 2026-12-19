# 2026-12-19: the pr_comments listing stops at a per-repository watermark

Item 880. Both GitHub passes of the tick talk GraphQL, which has no ETags, and a REST 304 (469 ms) is no faster than the
GraphQL listing (567 ms); the cost is the number of `gh` spawns. The `pr_comments` listing paged back to the oldest
`comments_updated_at` of the 14 day window: 5 pages for headwork, 2 for me-sim, 11 spawns a pass, median 6.6 s
(`docs/internals.md`, "PR comments").

- **The watermark.** Migration 0071 adds `pr_listing_marks (repo, listed_through)`: the newest host `updatedAt` that the
  listing and the reads of a repository saw in a pass where every page and every read of that repository succeeded. The
  next listing reaches back to `max(oldest stamp, listed_through - 10 minutes)` (`Store::listing_watermark`, the overlap
  is applied in SQL). A pull request with no stamp still lists the repository unbounded.
- **Why it is safe.** Everything the host changed before the watermark was listed and, when it had changed against its
  stamp, read in the pass that set it; a failed listing, batch or paged read sets nothing, so the next pass lists as far
  back as before and reads again. The 10 minutes cover an `updatedAt` the host stamps late. The live-task read on every
  pass stays, and the daily window pass ignores the watermark and lists back to the oldest stamp, so a change the
  watermark skipped is found within a day.
- **The mark only moves forward.** `set_listing_watermark` keeps the larger time.
- **Not chosen.** ETags (above). A watermark per pull request: the per-row stamp already exists and says what to read; the
  cost is in the listing pages, which are per repository.
