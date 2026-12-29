# A long proposals round is asked in pieces

Superseded by `2026-12-29-proposals-one-report.md`.

- **The limit counts per string.** Claude Code refuses "a question, label or description (about 2,000 characters at most)", so
  each question has its own limit and one call may carry several long questions. The evidence is that message: no numeric
  constant was found in the binary and no live call was measured. `ASK_TEXT_LIMIT` is 1800 UTF-16 units, the safer count.
- **Pieces are questions, up to 4 per call**, not one call each, so the user answers them together. A round can need more
  pieces than 4, so answers are recorded per question and accumulate across calls.
- **A question is matched by what it shows**, not by its exact text: each proposal's number, statement and alternatives,
  spacing ignored. A question that drops an alternative is refused.
- **No new event field.** A `proposals-decided` event already lists the numbers its reading decided.
- **Go:** the work starts when every proposal is answered, one of the answers asked for it and none is open.
- **A proposal's own limit is fixed at 1400**, whatever its position, so a carried proposal never stops fitting.
