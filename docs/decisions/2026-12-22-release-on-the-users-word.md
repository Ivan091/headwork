# 2026-12-22: a session releases headwork on the user's word

Backlog #951, variant A, the user's decision. It replaces "the user releases" of
`docs/decisions/2026-12-03-release-by-hand.md`; "manual only" stays: no merge, finding or schedule starts a release.

## Who releases, and on whose word

| Session | Word |
|---|---|
| The user | `headwork release`, typed |
| The desk, the console | the `release` tool while the newest prompt of the session is one the user typed |
| A worker of the `[update]` project | the `release` tool after an answered `Allow` ask of its own that names `headwork release`; one answer, one release |
| Parts, reviewers, explorers, workers of other projects | never |

A finding, a reminder, a ticket or a message of another session is no word of the user's. Publishing, uploads, logins and
the releases of other projects stay the user's alone. How it works is in `docs/autoupdate.md`, "Releasing:
`headwork release`".

## Exception to the version 1 freeze

The charter freezes the release machinery to fixes and deletions. The user makes an exception for this item only.

## Number

`release_tool_pct`: the share of `release.yml` runs that have a `release-triggered` event, from 0% to 80%. It is counted by
hand 30 days after the merge, from `gh run list --workflow release.yml` and `headwork log`. None of those runs may have
stopped in the job `full-gate`. If either is missed, the tool is removed.

## Choices

- The repository, the workflow and the branch are constants of the code or the config, so no session chooses what is
  released.
- The raw dispatch is refused from the start, not logged first: it would go around the gate check, the log and the number.
  A line that names no repository is judged by its folder, and only a folder of another configured project clears it.
- `headwork release` is a built-in pattern for `Allow` asks. It is not one of the guard's user-only patterns, which would
  refuse `--dry-run` too; `worker-admin`, `console-admin` and `desk-admin` refuse the command itself.
- The no-runner test is that of `scripts/run-class.jq`: it leaves out the summary job `gate` when it had a runner. That job
  runs always and fails whenever another job failed, so with it the test would never hold (run 51082198330, first attempt).
- A result that needs a look raises the standing finding `release-failed`; a refusal because a release already runs or
  nothing is new does not.
- A dispatch GitHub answered with an error still counts when its run appears. When GitHub cannot be read afterwards the
  result is "unknown" and the `Allow` answer is used up, for the release may be on its way.
- A release updates the machine by default, a worker's too: the `Allow` answer covers both, and `update: false` leaves the
  machine alone. The plain `update` tool stays the desk's and the console's.
- An item's allowed commands may hold `headwork release` on any kind of the `[update]` project that has the tool; other
  commands still need a main-only kind.

## Known limits

- The command may end with the session that started it. The release still finishes on GitHub and the `update-available`
  reminder appears, but the automatic update and the failure notice are lost.
- `rerun-unacquired.yml` re-runs a release that got no runner, twice. The command has reported that run as failed by then; when the
  second attempt publishes, the reminder tells the user, and the next release or a call with nothing new clears the finding.
- When the store stays unwritable after the dispatch, `release-triggered` is missing: the user is told, but the count misses
  that run and the `Allow` answer stands.
- The lock covers one machine. Two machines are kept apart only by the check for a running release and by GitHub.
