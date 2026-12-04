# 2026-12-04: a Go at the grill starts the item

Backlog #387 (`docs/backlog.md`, section 15, "The grill"). The user's recorded Go is the go, so `analysis_finish` takes no
`go` argument: it writes the analysis block (which makes the item analyzed) and leaves it in the same transaction through
a grill row that the guard allows the analyzer only while its newest recorded pick on the item is Go (`grill_go`, read
inside the move's transaction), else `GoNotPicked`. The user's start from Review is unchanged.

The start then runs as headwork (`Actor::Hook`), since a worker links no task but its own, through the same helper as the
user's start from Review (`ops::backlog::start_analyzed`): a plain item's task spawned from its plan, with the flag table
for what the plan leaves out. A failed spawn never fails the call (the item already moved): it is said in `spawn_failed`,
and `backlog start` retries. An epic is only moved: its runner holds while the analyzer lives, and the pump after the
analyzer's close starts the children.
