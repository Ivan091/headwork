# 2026-12-18: drop the SessionStart MCP probe, hint the tools in-process (#835)

Supersedes the probe part of `2026-11-30-mcp-probe.md`; its `NoMcp` and `NeverConnected` causes, the `mcp-probe` event and
`headwork mcp-missing` stand.

The probe started a `headwork mcp` child on every task session start (`startup`, `resume`, no source), spent up to 8 s of the
15 s hook on it and injected a "reachable (N tools)" line. The store holds 820 probes since 2026-11-30, all ok, and no
`mcp-missing` report was ever made: it paid a process start per session to learn nothing.

## Decision

- The hook builds the hint line in-process. `ToolView` (`ops/mcp.rs`), a view over `&Store` and `&Identity`, holds the tool
  filter that `Server::listed` used (lead, reviewed, reviewer, explorer, epic explorer, analyzer, console and desk), and both
  `tools/list` and the hook use it, so the hint names exactly what the server lists.
- The line gains one clause: if the select finds no headwork tools, run `<exe> mcp-missing` and use the CLI `report` and
  `recap`.
- `probe`, `probe_with`, `plugin_command`, `unreachable_section`, `BUDGET` and the hook's `mcp-probe` event are removed;
  `ops/mcp_probe.rs` is now `ops/mcp_missing.rs` (the event name `mcp-probe` stays, with `record` and `missing_instruction`).
- `[hooks] mcp_probe` and `mcp_probe_command` are retired (since 2026-12-18, no replacement); they still load.

## Accepted risk

A broken server is no longer measured at start. A reviewer part is found by `NeverConnected` within
`connect_within_min` (10 minutes); any other session finds it itself: its first `ToolSearch` finds no headwork tools, and the
hint line then tells it to run `mcp-missing` and use the CLI fallbacks. The measured failure rate is 0 in 820 probes.
