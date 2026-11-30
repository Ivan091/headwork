# 2026-11-29: an unanswered Dispute ask is settled by a fallback after an hour

Superseded the same day by `2026-11-29-disputes-never-ask.md`: disputes no longer ask the user, so nothing times out.

Ask 555, a level-2 review `Dispute`, blocked its review and the lead's whole chain for 9.3 hours (backlog item 270). The
user's decision: after a timeout with no answer the finding is kept, so the reviewer's finding stands and the lead
fixes it.

`[reviews] unsettled_timeout_min` (60; 0 never) and `unsettled_fallback` (`keep`, the default, or `accept`) are shared
`[reviews]` keys, so `config sync` carries them like the others. The timeout is in minutes, like `stall_after_min`, so the
key keeps the `_min` suffix instead of the bare `unsettled_timeout` of the brief. The tick applies the fallback through
`answer_disputes`, the code of the user's own answer, so the state machine, the finding resolutions and the next step
are the ones an answer takes; `keep` becomes `user-kept` (the lead must fix it) and `accept` becomes `user-dropped`.
The time is the review's last move, which the verdict that raised the ask logs. Each settled finding is one
`review-unsettled` tick finding, and the digest lists them under `Decided for you` for 48 hours with how to reverse them
(reopen the finding or tell the lead). No store migration: the decision lives in the event log.
