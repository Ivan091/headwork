# 2027-01-02: an analysis names what its item waits for

`analysis_finish` takes `after` and `installed` (backlog #1192, epic #1184). An item under analysis is `in_progress`, so no
other tool could give it a dependency, and a Go started the build at once: three builds between 2026-12-20 and 2027-01-02
began by waiting, each holding an in-progress slot. The user accepted the change to the frozen Planning area on 2027-01-02.

- A waiting Go moves the item to the backlog and records the go. The dependency block and the item runner that exist then do
  the rest, with no schema change.
- `check_dependency` is unchanged for every other caller. The finish transaction alone takes its item as one in the backlog.
- The edges, the move and the go are one transaction, so a crash cannot leave the item startable without its dependencies.
  The go recorded under a dispatch pause moved into it too.
- Verdict `single` only: an epic's children are ordered with `plan_depend`.

Rejected: letting a started item take a dependency, which would stop a running task; and a new block reason for a waiting
go, which needs a migration and a second runner path.
