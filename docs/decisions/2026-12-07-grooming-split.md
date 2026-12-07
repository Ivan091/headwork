# 2026-12-07: grooming split into code and a ticket

Epic #223, child C7. The orchestrator's grooming did two kinds of work: a mechanical one (which items can run tonight) and
a judgement one (drops, dependencies, epics, order).

- The mechanical part is a pure function, `night_candidates`, over the night runner's own readiness rule, plus the
  single-chain warning of `headwork:grooming` section 7. It serves `GET /api/night/candidates`, the dashboard's Tonight line
  and an evening notification. The user flags candidates with the multi-select of C5; nothing is flagged for them.
- The judgement part is a `groom` ticket: an `explore` task the user starts from the dashboard, which stores proposals as
  `note` outputs with a `groom` meta object. The user applies each with the existing write routes; the explorer edits
  nothing. No new output kind was added: a kind is a word in the unread and view code, and a `note` with a meta object
  needed none of it.
- A groom ticket is an ordinary item whose task is spawned directly from the groom brief, with no analysis step: it is a
  reader of the backlog, not an item to plan. It starts at once and is never on the night list.
- The evening line goes out from three hours before `[night] from_hour`, once a day, and only while a candidate is not
  flagged yet, so a user who flagged everything hears nothing.
- `headwork:grooming` stays for the orchestrator's life and says so; its section 7 reads the candidates from the code.
