# 2026-12-24: an item with no task is reported, and a refused go blocks it

`2026-12-23-stranded-items.md` made `unblock` send such an item to `backlog`. Two ways into the state were left: a go after
an analysis whose spawn is refused, and an item already there. The refused go now blocks a plain item `task_lost` with the
refusal as its note; a retry or a `backlog start` of a stranded item does so only for the user-only check on its brief,
since any other refusal is told to the person who asked. A spawn typed by hand with its own brief file blocks nothing. The tick keeps
`item-stranded` for what remains, after an hour, so a runner that just claimed an item is not named. It carries a notice
like `item-held-long`, so `[notify] push = "failures"` keeps it in the digest only. Backlog #987.
