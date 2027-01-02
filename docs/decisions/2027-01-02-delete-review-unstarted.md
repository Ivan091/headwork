# 2027-01-02: the `review-unstarted` rule is deleted

Backlog #1175 (#856, step 1 of 6), accepted by the user on 2027-01-02. `stop-unfinished` covers a requested review nobody
started (cause `review-never-started`) and enforces it. The deleted rule only logged and was judged first, so such a stop
went through; now it is refused.

Evidence, every would-deny event since 2026-12-01: 2 hits, on 2026-12-11, in one task whose pull request had already
merged, so no review could start.
