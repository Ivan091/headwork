# Retry respawns an unanalyzed item from its lost task's brief

Date: 2026-12-05. Backlog items cdc-streams #23 and #28 had tasks spawned straight from a brief and never analyzed. Their
tasks were lost, and Retry refused them (`NotAnalyzed`) while Re-analyze needs `[hooks] brief_writable`.

- `retry_refusal` admits an item never analyzed when its lost task's brief file is readable (`RetryFacts::task_brief`); an
  analyzer's brief still never counts (`LostAnalyzer`).
- `item_plan` falls back to that brief when the item has no stored one.
- A refused write over several items puts its refusals in `error`, so the page says why instead of "refused (409)".
- `headwork doctor` warns (`plan-folder`) when `[hooks] brief_writable` is empty.
- `POST /api/tasks/<id>/cancel` and a Cancel task button drop and close any task that is not over.
