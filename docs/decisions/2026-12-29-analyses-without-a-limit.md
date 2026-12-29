# 2026-12-29: analyses start without a limit

Backlog #1075. The user accepted all seven proposals of its analysis on 2026-12-29: answer every planning question in one
sitting, then leave while the builds run.

## What changed

- The cap `[dispatch] max_analyzers` (default 1) is gone; the key is retired and only warns. Every idea gets its analyzer in
  the pass that finds it, inside `many_sessions` (20) minus the live sessions and the
  queued tasks.
- A full In progress or Needs you column no longer holds an analysis back. Both still gate builds.
- There is no separate off switch: `headwork dispatch pause` stops analyses together with builds.
- The board's Analyze column shows every waiting idea.
- The analyzer's rules ask it to put the design choices of the whole plan in its own rounds. Permission questions for
  user-only commands stay at the moment they run.

## Why

- The cap bounded cost (`2026-12-08-analysis-runner.md`), which the charter of 2026-12-18 no longer limits.
- 72% of the time an idea waited for the slot, its holder was waiting for the user (84 starts since 2026-12-09).
- The In progress limit worked against the goal: the first answered items started to build, filled the column, and the other
  analyses waited for the builds.

## Turned down

- A cap that does not count analyzers waiting for the user: more code for a bound nobody needs.
- A separate off switch for the runner: a setting nobody used.
- A guard against plans that clash: overlap was normal under the cap of 1, and each task rebases before its checks.
- A screen that collects the open rounds: only the user's answer in the worker's own pane counts.

## Accepted risk

Unanswered analyzers hold live sessions, so 15 open rounds leave 5 sessions for builds and their reviews.
