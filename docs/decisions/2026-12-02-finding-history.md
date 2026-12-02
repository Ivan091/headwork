# 2026-12-02: Finding history is an event written by the store; ask headers get their own column

`Store::resolve_finding` takes the actor and a `FindingBy` (`lead | reviewer | tick | user`, a small enum in the store, not
the global `Actor`, because `Actor` says which component acted while the history needs which role decided) and writes one
`review-finding` event in the transaction of the row update. Callers cannot forget to log, and a write that changes neither
the resolution nor the note logs nothing. Delivery (`null -> open`) counts as `reviewer`, since the reviewer side hands the
finding over.

The ask header lives in a new column `asks.header` (migration 0044). `asks.topic` stays unused for it: `topic IS NULL` marks a
session's own ask and tick asks are looked up by `(task_id, topic)`. Old rows keep a null header.

`headwork review show` is the read; the dispute counts are one SQL over the events (`docs/review-flows.md`, section 18), not a
report command.
