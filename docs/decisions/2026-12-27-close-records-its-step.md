# 2026-12-27: a claimed close records its step, and `ps` has a limit

Backlog #1058. In the live eval run `greenfield` a finisher held a close claim for 146 s and the store said only
`close-claimed`, so the step it waited in could not be told. The cause is not proven. The user accepted on 2026-12-27:
record what a close is doing, and limit the one external call of a claimed close that had none, Git Bash's `ps`.

The running step goes to a file of its own, `<home>/closing/<id>.step`, since Windows does not let one process read a
locked file. It is rewritten at each step and removed with the claim; one older than the claim, told by the lock file's
modification time, which each claim sets, is ignored. A claimed close over 10 s, launcher wait included, logs one
`close-slow` event with every step's time: one event for a slow close instead of one for every step of every close.

A `ps` that runs over 10 s is ended and no other `ps` path is tried. Its table then counts as unread: `reap` judges no
shell orphaned, and a gate slot held by a Git Bash pid counts as held. What gets worse: such a close may leave a
left-over shell behind, for a later pass.
