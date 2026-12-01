# Decisions and review outcomes live on the ticket

Phase P4 of epic #306. An answered ask becomes a `decision` output and a finished review a `review_summary` output plus
`reviews.summary` and `reviews.outcome`, both written inside the store transaction that answers the ask or ends the review,
so no caller can forget them. Migration 0042 backfills them.

- Chosen: the single item the task works on, as `item_output_add` does, and nothing when there is none or several.
- Chosen: `docs/decisions/*.md` stay the long-form record (the user's decision); a decision output may carry its path.
- Chosen: permission and tool asks and asks headwork settled itself are not decisions.
- Chosen: decision and review summary rows never supersede by title, since the same question recurs.
