# 2026-12-11: The Stop gate exempts watched and reported turns, and the console's questions

Item #613, from the analysis of #602. `stop-wait-unwatched` fired 464 times since 2026-12-01, mostly on turns that were
already covered. It now also requires that the turn has not reported `done` or `blocked`, that no background work waits
for its notification (`waiting_background`), and that no lead waits on a part, its review part included (`waiting_part`).
The rule stays in `Log` mode; a merged pull request at the host stays exempt.

`stop-plain-question` no longer fires for the console role: 41 of its 47 denies came from the removed orchestrator, and the
console is the user's chat. Workers keep it, user present or not.
