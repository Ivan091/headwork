# 2027-01-02: merge-ask-unanswered enforced

Backlog #1176 (#856, proposals round 1), accepted by the user on 2027-01-02. `merge-ask-unanswered` moves from `Log` to `Enforce`.

A merge of a task on `merge: ask` with no answered `Merge` ask is refused.

Evidence: 14 would-deny from 2026-12-06 to 2026-12-08, all real: nine tasks on `merge: ask` merged with no `Merge` or `Review`
ask ever opened. No task has used `merge: ask` since 2026-12-10, so the rule guards only a future choice of the user's. The
facts are read as before: an unreadable fact refuses.
