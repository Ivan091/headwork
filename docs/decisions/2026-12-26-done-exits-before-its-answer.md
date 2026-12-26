# 2026-12-26: the MCP `done` closes the session before its answer is written

`Server::respond` handles a request and then closes the task a `done` finished, so the exit ladder runs while Claude still
waits for the answer. The order stays: Claude acts on `/exit` during an MCP call at once, and writing the answer first
would start a new model turn for `/exit` to land in. Commit 29913f7c (2026-11-21) had reversed the earlier order by
accident; the exit ladder (2026-11-27) has only ever run in this one.

Measured on one machine, 2026-11-27 to 2026-12-26: of 1064 MCP `done` self-closes, 1006 (95%) left on the first plain
`/exit`, during the running call, at a median of 0.9 s; 58 ignored the first `/exit` (median 33 s to leave). No transcript
holds a successful `done` answer.
