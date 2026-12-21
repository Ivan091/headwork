# Drop the `config` tick stage; list every stage in the cadence table

Decided 2026-12-21 in the #123 tick cleanups (item e123-128).

## Decision

- The `config` stage only resolved open `config-stale`, `config-drift`, `epic-migration-second` and `epic-merged-early`
  findings by their stored rule text on every full pass (`docs/decisions/2026-12-07-retire-config-sync.md`). Store
  migration `0079_resolve_retired_findings.sql` now resolves those findings once, logging a `finding-cleared` event for
  each as the stage did, and the stage and its `STAGES` entry are gone. `Store::resolve_retired_findings` went with it.
- `pr_comments` and `dispatch` run in `tick_pass` but were missing from `STAGES`, so they were slow only by the default.
  They are listed in run order, and a test fails when the stages a full pass runs and `STAGES` differ.
- The `tick-pass` line in `tick.log` gains `; stages name spawns/ms, ...` for every stage that started a child process or
  took 100 ms or more, in run order, on one line, after `slowest` and before the `github` part.
- The Zellij host remembers, per process, a session it could not touch (a client is attached, the client lookup failed
  or the touch failed) and looks at it again after an hour. Before, each full pass ran a `list-clients` call for every
  session without a touched marker, and a failed touch was retried every pass; a session the user watches never gets
  a marker.
