# 2027-01-02: proposals name their dependencies, and an accepted round is the go to file

Backlog #1190. Supersedes in `2026-12-20-proposals-go-to-analysis.md` two points of "Decisions": that a proposal enters
the backlog unblocked (it is blocked `depends` while an item it names is not done), and that explorers keep their
pick-limited path without exception. The rest of that file stands. Also supersedes the pick-only rule of
`2026-11-27-explore-kind.md` (an explorer adds only what was picked) and `2026-12-08-explorer-creates-epic.md` (its epic
needs a pick).

## Evidence

From 2026-12-20 to 2027-01-02 `backlog_add` refused a dependency 11 times in 10 tasks, 7 of the 11 links across projects.
Each worker filed again with "start after #N" as text, which headwork ignores, and #1181 started while #1174 was still
being built. In the same period 9 of 14 `Backlog` questions had the user pick again an item just accepted as a proposal.

## Decisions

- The `backlog_add` of a lead, a part and an exploration takes `after` and `installed`, naming any open item of any
  project. An epic, a parent (other than an exploration's own epic) and the owner `user` on a proposal stay refused; so
  does an epic's parent. A cancelled dependency, a cycle and the limits of `installed` stay refused.
- An exploration whose newest proposals round is accepted with a go (implement) and nothing open, and no later `Backlog`
  answer, files without a `Backlog` pick, its one epic too. headwork cannot tell whether an add
  matches an accepted proposal, so the rule is the explorer's: file only what
  the accepted round names; anything else still needs the `Backlog` question.
- A child of the exploration's epic may not name that epic in `after` or `installed`.
- Once any round of an exploration was accepted with a go, it has one epic in all: a later `Backlog` answer neither forgets
  that epic nor allows a second, also when the round never led to one. This narrows "once per pick" for such a task.
- An item with an open dependency is still not analyzed until the dependency is done.

## Number

`tools.failed_pct` from 4 to 3.
