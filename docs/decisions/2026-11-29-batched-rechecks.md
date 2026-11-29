# Batched re-checks (2026-11-29)

Backlog #266. Batched verify cut level-2 fresh tokens by 39% and wall time by 45%
(`notes/review-time-analysis-2026-11-29.md`), but re-checks after the lead's `review_resolve` still ran one subagent per
finding.

Decision: the reviewer lead runs one re-check subagent per `review_resolve` call. It gets every finding, its answer and
the new diff, and returns one verdict per finding, each judged on its own. `review_verdict` already takes all answers in
one call, so only the reviewer rules and `docs/review-flows.md` change; no flow node is involved, because re-checks were
never nodes. A single answer keeps the one-finding prompt.
