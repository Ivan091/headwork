# headwork charter

Standing reference, set 2026-12-18 in the strategy grill (item #841, epic #842). It replaces the goals of `docs/history/design.md` section 1. Each line has its decision file in `docs/decisions/2026-12-18-*.md`. A new session answers "may I build X" from this page.

## What headwork is

A private daily platform for home and work. One Rust binary that keeps tasks, sessions, worktrees, pull requests and asks in one store and enforces the rules in code.

- **Audience:** the user alone, at home and at work. Never built for strangers.
- **Two modes on one core:**
  1. unattended code items, from go to merge;
  2. standing sessions the user steers and closes (scenes, tuning, research, work tasks).
- **It is the project, not a side tool.** No cap on effort or on its share of the user's work.

## Leverage, counted

headwork is judged by numbers from `headwork numbers` (#843): unattended merged work, attention saved, nothing lost. Every feature must move one of them. Numbers are built before anything else.

## Cost and models

No cost ceiling: nothing stops or asks because of cost. The model ladder is enforced: Haiku for lookups, Sonnet by default, Opus for delicate work. An Opus subagent or part without a recorded reason is refused.

## Statements

- **2027-03-18:** both modes live in headwork, and spend in sessions headwork did not start is under 5% on a 7-day window (12% on 2026-12-11 to 12-18). Read on both machines.
- **2027-12-18:** a finished version 1, declared by the user. After that effort drops to upkeep and a new idea needs a strong reason.

## Version 1 scope

| In | Frozen (fixes and deletions only) |
|---|---|
| Standing sessions (#827, in full) | Review |
| The numbers | Planning |
| A reliable core: quiet workers, lost sessions, rules that enforce | Surfaces |
| One host: Zellij | Release machinery |

Rules that only log, and tick stages that only shadow, added from now on get a verdict date at most 14 days after they are added, then are enforced or deleted. Those that exist on 2026-12-18 are all due 2027-01-08.

### Frozen paths

| Area | Paths |
|---|---|
| Review | `crates/headwork/src/ops/review*.rs`, `crates/headwork/src/ops/flows.rs`, `crates/core/src/review/*`, `crates/store/src/review*.rs`, `flows/**`, `rules/reviewer.md` |
| Planning | `crates/headwork/src/ops/analysis*.rs`, `crates/headwork/src/ops/epic.rs`, `crates/headwork/src/ops/epic/*`, `crates/headwork/src/ops/explore.rs`, `crates/headwork/src/ops/propos*.rs`, `crates/core/src/proposals.rs`, `crates/store/src/analyses.rs`, `crates/store/src/epics.rs`, `crates/store/src/grill.rs`, `crates/store/src/proposals.rs`, `rules/explorer.md`, `plugin/skills/todo/*` |
| Surfaces | `crates/headwork/src/ops/console.rs`, `crates/headwork/src/ops/control.rs`, `crates/headwork/src/ops/entry.rs`, `crates/headwork/src/ops/desk_reload.rs`, `crates/headwork/src/ops/item_digest.rs`, `crates/headwork/src/ops/sidebar*`, `crates/headwork/src/ops/title.rs`, `rules/console.md`, `rules/desk.md` |
| Release machinery | `crates/headwork/src/ops/release*.rs`, `crates/headwork/src/ops/mcp_release.rs`, `crates/headwork/src/ops/update.rs`, `crates/headwork/src/ops/update/*`, `crates/headwork/src/ops/install.rs`, `crates/headwork/src/ops/installs.rs`, `crates/headwork/src/ops/build_watch.rs`, `crates/core/src/release.rs`, `crates/core/src/update.rs`, `crates/store/src/release.rs`, `crates/adapters/src/release.rs`, `.github/workflows/release.yml`, `scripts/release-*` |

The paths are git globs from the repository root (`*` does not cross `/`). Files shared with allowed work (the item
store, the board and digest, `mcp.rs`, `mcp_console.rs`, `config.rs`, `tick.rs`, `hook.rs`) are left out on purpose.
`scripts/freeze-check.sh`, a step of `scripts/check.sh`, fails a branch whose `feat` commits add more than 20 net lines
to these paths, unless the pull request body has the line `Freeze: go by the user, <YYYY-MM-DD> (#<item>)`. The check
reads the form of the line only, not the store.

## May I build X?

1. Is X in a frozen area? Only if it is a fix or a deletion, or the user ordered it, on record in the line
   `Freeze: go by the user, <YYYY-MM-DD> (#<item>)`.
2. Does X have a number named before the build, and a count to read it? If not, name one or do not build.
3. Check the number 30 days after the merge. If it did not move, delete X.
4. Does X work for all four projects (me-sim, me-studio, headwork, me-sim-site)? Where they conflict, me-sim wins.
5. Does X add a second way to do a job that has one (hosts, quiet-worker mechanisms, planning paths, extra hands)? Do not; the stop list removes them.

## Version 1 checklist

Version 1 is declared when all of this holds for four straight weeks:

- both modes run on Windows and on the Mac, at home and at work;
- the weekly numbers are reported on both machines;
- no rule only logs and no tick stage only shadows;
- one real host adapter;
- the "words with several meanings" table in `docs/glossary.md` is empty;
- every feature merged after the feature test landed passed its 30-day check or was deleted.
