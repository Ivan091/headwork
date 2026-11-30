# 2026-11-29: disputes never ask the user (#290, #291)

The user's decision: the user is never asked about a review Dispute. A dispute the reviewer lead does not accept stays a
finding, and the implementing lead fixes it. It replaces the hour-long fallback of `2026-11-29-dispute-fallback.md`,
which only shortened the wait.

The data (`notes/review-disputes-never-ask-2026-11-29.md`, reviews since 2026-11-23): only level 2 ever asked, 11 of its
97 kept-or-accepted disputes, in 7 asks. The user kept the finding 10 times and dropped it once, and 8 of the 10 kept
findings were real defects or test gaps. A kept finding cost the lead 2 to 43 minutes; one ask waited 559 minutes.

Two new finding resolutions, `reviewer-kept` and `cited-accepted`, and so a store migration (`*_review_decided.sql`,
the `resolution` check of `review_findings`), numbered after the night list's migration once that merges, since the
schema version is the migration's place in the list and a store test pins the file numbers to it. `reviewer-kept` awaits the lead like
`user-kept` and may not be disputed again. The old words stay readable for old rows, and `asking`, `answer` and the
`unsettled` value `ask` (read as `keep`) stay for one release.

A dispute that cites the brief or a recorded user decision as `file:line` is accepted rather than kept, once the
re-check confirms the line says what the lead claims (`cited-accepted`, the citation stored in the note). The one drop
in the data was a finding against a documented design, and reviewers already accept brief-citing disputes; keeping
them would make the lead fix what the user already ruled out. Accepted is reversible: the digest lists each cited accept
under `Decided for you` with how to have it fixed anyway.

Every keep and cited accept is logged as a `review-unsettled` event (`by`: reviewer or cited) so the digest can list
them; events older builds wrote read as `timeout`. `[reviews] unsettled_timeout_min` and `unsettled_fallback` are still
parsed and ignored. A review an older build left in `asking` is settled by the next tick, without waiting and whatever
`[hooks] enforce` says.
