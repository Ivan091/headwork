# 2026-12-22: the backlog tools agents use

Backlog #947. From the transcripts of 2026-12-01 to 2026-12-22 (about 2,230 item and board MCP calls, counted by a
script, so close and not exact): 14% failed, 92 to 115 of 466 `item_output_add` calls were refused, 90 of 486
`item_show` results were over 20,000 characters, and 60 commands read ticket tables straight from `state.db`.

## Decisions

- **Outputs reach the right item.** A reviewer part stores on the item of the task it reviews; a task linked to or
  exploring an epic may name the epic or its children; the console and desk have `item_output_add` with `id` required. A
  refusal names the allowed ids. The `worker-backlog-cli` guard reads the same list.
- **`item_show` is compact,** with `include` for the history and a count of what is left out. Only the MCP tool changes:
  `backlog show` and the dashboard stay whole.
- **Arguments are reshaped by the input schema** (scalar to list, numeric string to integer). `argv` is left as written:
  one command line string is not a one-word argument vector.
- **State refusals name the next step.** A user's block of an item blocked for `decision` or `event` replaces reason and
  note. It is one guard, so `backlog block` in the CLI does the same. A dependency block, a pause and an analysis under
  review are still not replaced: the first two have their own way out, and a new block would end the review.
- **`backlog_list` for every role,** with `ids`, `q`, `limit` (100) and titles in place of texts.
- **No `changed_since`:** no transcript showed the need. **No bulk edits:** console tools are frozen until version 1.
- **The counts** are one event per item tool call and one per direct read of the ticket tables, no migration.

## Tool list budgets

The `tools/list` budgets are the measured size plus about 5%, rounded up to 50 bytes.

| Role | Tools | Bytes | Budget |
|---|---|---|---|
| plain worker | 23 | 10,150 | 10,700 |
| worker under review | 25 | 11,241 | 11,850 |
| reviewer part | 28 | 12,960 | 13,650 |
| lead | 28 | 15,759 | 16,550 |
| explorer | 28 | 15,759 | 16,550 |
| analyzer | 27 | 15,585 | 16,400 |
| epic explorer | 34 | 20,556 | 21,600 |

## The numbers

Read from `headwork numbers` (`docs/numbers.md`, figure h), 30 days after the merge. A number that has not moved means
its feature is deleted.

| Feature | Number | Before | Target at 30 days |
|---|---|---|---|
| Outputs reach the right item | share of `item_output_add` calls refused | about 20 to 25% | under 5% |
| Compact `item_show` | share of `item_show` results over 20,000 characters | 18% | under 3% |
| Coercion and refusals | share of item tool calls that fail | 14% | under 7% |
| `backlog_list` filters | commands reading ticket tables from `state.db`, per 3 weeks | 60 | under 10 |

The "before" figures come from transcripts and count every session; the events count managed sessions only.
