# Proposals ask options and inline alternatives (2026-12-19, #865)

- The `Proposals` ask offers three options: `Accept all and implement (Recommended)`, `Park`, `Drop` (`core::proposals::ask_options`). The
  free-text Other answer stays; no option stands in for it.
- The letters stay: the first alternative is A, the statement has no letter. The ask line reads `3. Use the ledger table (A: new table · B: a file)`.
- Alternatives are asked for, not required: the tool description and every role's rules say so, core validation is unchanged (it also
  validates stored rounds, so a minimum would break old ones).
- The old labels `Accept all` and `Implement` still map in `Reply::from_answer`, so a round asked before the update or a stale brief reads right.
- Park and Drop outside the analyzer are rules only: a worker or lead blocks its item (`item_block` decision, `parked at proposals round N`) or
  reports `dropped by the user`, and closes with `done` partial; the desk drops the round. The analyzer's picks already park or cancel the item.
- Alternatives are shown inline in full, no truncation; the tool description asks for a few words each.
- The hook rule `proposals-options` (enforced) refuses a `Proposals` ask whose options are not exactly those three labels.
