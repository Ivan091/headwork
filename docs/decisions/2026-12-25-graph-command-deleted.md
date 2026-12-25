# 2026-12-25: `headwork graph` is deleted

Backlog item #1023, proposal 9 of #1009, accepted by the user on 2026-12-25.

## Decision

The command `headwork graph` is deleted with the code only it used: `headwork_core::graph`, the store's graph reads
(`graph_facts`, `spend_of`, `events_after`, `event_range`), `ops/graph.rs` and the text rendering. `log`, `board` and
`status` are unchanged.

This reverses the line of `2026-12-12-dashboard-removed.md` that kept `headwork graph [--json] [--at T]` in place of the
web graph.

## What stays

The `agents` table (migration 0020) and the usage reader that fills it, and the `to` and `summary` of the `SendMessage`
`tool-used` event. Dropping that data was not part of the accepted item, and the change needs no store migration.

## Reversible

A revert of the change restores the command; the data it drew from is still written.
