# 2026-11-29: review parts skip the worker queue

A review part (kind `review`, shape part) starts without waiting for a worker slot: `check_start` skips the `max_workers`, `idle_overflow`,
project cap and `max_parts` checks when `StartFacts.slot` is `SlotClaim::Review`. Machine mode, main-only kinds, dependencies and the Fable
approval still apply, and the part still counts as a slot holder for every other task. The lead holds its slot while it waits on the
review, so a review part that queues can deadlock the machine; reviews also run no builds (no `gate-acquired` events), so gates cannot
deadlock on them. The store logs `review-queued` with `queued_s`, the seconds from the part's creation (`queued_at`) to its first move to `spawning`, 0 when it started at once.

The choice is to skip the caps rather than reserve a slot for reviews. It is simpler (one enum on the guard, no new config key) and
deadlock-free for any number of concurrent reviews, whereas one reserved slot still queues the second concurrent review behind the first
and needs a new config key. The bound: at most one live review part per lead under review (a reopened reviewer keeps its part), so the
machine runs at most 2x `max_workers` sessions in the worst case. The remaining risk is memory and rate limits at that peak.
