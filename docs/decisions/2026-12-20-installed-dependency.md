# 2026-12-20: a dependency edge can wait for the install

Epic #887's child #894 depended on #889, #890 and #892 but needed a headwork release containing them installed, not only merged.
`Dependency::Merged` counted as met, the runner started it the moment #890 merged, the worker found nothing to do and the session
waited for hours (#912).

An edge now has a need, `DepNeeds::Merged` (default) or `Installed` (`backlog_deps.needs`, migration 0072). An `installed` edge is
met when the dependency is done and its merge commit is an ancestor of the installed headwork's commit. It is allowed only on
dependencies of the `[update] project`, the project the binary is installed from; any other is refused when the edge is set.

Choices taken:

- The store holds no git. A tick stage `installs` reads the facts (the merge commit through the new `GitHost::pr_merge_commit`,
  the ancestry through `git merge-base --is-ancestor` in the project's main checkout) and records them on the edge
  (`installed_at`, `merge_commit`, `checked_for`); the store settles dependants from those marks.
- The installed commit is read from the newest `update-installed` event. That event now carries `commit`; older events are read
  from the commit inside their `to` line (`<version> (<commit>, schema <n>)`); with no event the running build's commit is used.
- A dependency found not installed is read again only when the installed commit changes; the merge commit is read once.
- A failed read fails safe (not installed) with a `tick-error` naming the dependency; the tick goes on.
- `Dependency::MergedNotInstalled` and `Refusal::DependencyNotInstalled` make `check_start` refuse a task whose item still waits
  for an install, as a second line behind the item's block.
- Surfaces: `backlog depend --installed`, MCP `backlog_add` `installed` (a list, `after` stays merged), `plan_depend` `installed`
  (a flag), the chip label `merged, not installed`, and `dep_frontier` keeps such a dependency as a leaf.

Migration: none beyond the store migration, which headwork applies itself.

Review round 1 (PR #607), settled in a follow-up:

- The install marks of an edge (`installed_at`, `merge_commit`, `checked_for`, and the read failure below) are cleared when the dependency leaves `done` or becomes `done` again, so a second merge is never judged by the first one's facts.
- A failed read is remembered (`read_failed_at`, `read_error`, migration 0073) and tried again after ten minutes; meanwhile the stored error keeps the `tick-error` standing.
- The chip, the stage label and `dep_view` take "merged, not installed" from the rendered dependent's own `uninstalled_deps`, not from any dependent.
- The start refusal uses the same predicate as the item block: the dependency is done and its edge is not marked.
- The newest `update-installed` event wins over the running build's commit on purpose: the running process may be older than the installed binary, and only `update` writes the event after an install. A binary installed by hand is not seen until the next update; the user then runs `headwork update`.
