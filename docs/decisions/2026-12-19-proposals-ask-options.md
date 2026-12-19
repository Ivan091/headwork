# Proposals ask options and inline alternatives (2026-12-19, #865)

- The `Proposals` ask offers three options: `Accept all and implement (Recommended)`, `Park`, `Drop` (`core::proposals::ask_options`). The
  free-text Other answer stays; no option stands in for it.
- The letters stay: the first alternative is A, the statement has no letter. The ask line reads `3. Use the ledger table (A: new table · B: a file)`.
- Alternatives are asked for, not required: the tool description and the worker, desk, explorer and analyzer rules say so (`rules/lead.md` refers to the worker rules), core validation is unchanged (it also
  validates stored rounds, so a minimum would break old ones).
- The old labels `Accept all` and `Implement` still map in `Reply::from_answer`, so a round asked before the update or a stale brief reads right.
- Park and Drop outside the analyzer are rules only: a worker or lead blocks its item (`item_block` decision, `parked at proposals round N`) or
  reports `dropped by the user`, and closes with `done` partial; the desk drops the round. The analyzer's picks already park or cancel the item.
- Alternatives are shown inline in full, no truncation; the tool description asks for a few words each.
- The hook rule `proposals-options` (enforced) refuses a `Proposals` ask whose options are not exactly those three labels.
- A worker's Drop ends in `done` partial, which blocks the item (partial); it does not cancel it. This is deliberate: the cancel stays the user's `backlog cancel`, as the analyzer path is the only one headwork cancels on.
- To fit the 9500-byte rules limit, `rules/worker.md` lost some words elsewhere: "for this task" became "here" in the Allow line, "never close another task" and "when stuck" went from the closing text, the `tick --install` line reads "without an `Allow` ask for it", and the `worktree_add` and delegation bullets are shorter. The meaning of each rule stays.
