# 2026-12-20: proposals go straight to analysis

Superseded in part on 2026-12-29: there is no analyzer cap any more (`2026-12-29-analyses-without-a-limit.md`).

Backlog #920, variant B. Supersedes "Lead proposals" in `2026-12-07-start-holds.md`.

## Evidence

From 2026-12-10 to 2026-12-20 leads made 19 proposals. The user moved every one out of its `decision` block (median about
6 minutes), and the 2 later cancelled were not caught by the block. The block cost a touch per proposal and decided
nothing the analysis grill (Accept, Park, Drop) does not.

## Decisions

- A proposal enters the backlog unblocked, an ordinary agent idea that the analysis runner picks up. The grill is the
  user's only gate on self-filed work.
- The proposing task is named in a note line (`Proposed by <task> (item #N)`) and in the `item-proposed` event, never
  linked to the item: a linked task would make the item "worked on" and the runner would skip it.
- No cap per task and no depth cap: a task started from a proposed item may propose too.
- Parts propose too. A part has no item of its own, so its note and `lead_item` name its lead's. Other workers that are
  neither lead nor part stay refused. Explorers keep their pick-limited path, so a part of an exploration stays refused
  too: its exploration adds.
- The analyzer of a proposed item first searches the open backlog for the same work and rejects a duplicate
  (its brief says so for
  an item with that note line; instructions only, no similarity check in code).

## Runaway bound

Only `[dispatch] max_analyzers` (default 1), the grill, the WIP limits and `many_sessions`. There is no cap on proposals:
the risk is a long idea queue, and Park or Drop clear it.

## Check, 30 days after the merge

Run on `<home>/state.db`, read only. Median minutes from `item-proposed` to the first `analysis-started` of each item:

```sql
WITH waits AS (
    SELECT (julianday(min(a.at)) - julianday(p.at)) * 1440 AS minutes
    FROM events p
    JOIN events a ON a.type = 'analysis-started' AND a.id > p.id
        AND json_extract(a.data, '$.item') = json_extract(p.data, '$.item')
    WHERE p.type = 'item-proposed' AND p.at >= :merged
    GROUP BY p.id
),
ranked AS (
    SELECT minutes, row_number() OVER (ORDER BY minutes) AS n, count(*) OVER () AS total FROM waits
)
SELECT total, avg(minutes) AS median_minutes FROM ranked WHERE n IN ((total + 1) / 2, (total + 2) / 2);
```

Proposals per week:

```sql
SELECT strftime('%Y-%W', at) AS week, count(*) AS proposals
FROM events
WHERE type = 'item-proposed' AND at >= :merged
GROUP BY week
ORDER BY week;
```
