# Review level by changed behaviour

2027-01-01, item #1160, accepted by the user (desk round 4A and proposals round 1).

Level 1 is the planned review for a headwork task, and level 2 is for a change of behaviour in a delicate area. The rule is in
[`CLAUDE.md`](../../CLAUDE.md), "Review level of a headwork task", and only there.

## Why by behaviour, not by file

The flag table already defaults code tasks to level 1 (`default_review` in `crates/core/src/flags/table.rs`), so every
level 2 was written by a planner. A replay over the 186 headwork pull requests merged from 2026-12-18 to 2027-01-01 (90 at
level 1, 69 at level 2, 2 at level 3, 25 without a review) showed that a rule read as "touches a file of these areas" would
drop only 10 of the 69 level 2 reviews and raise 57 of the 90 level 1 ones. The path patterns of the replay were
approximate.

## What led to level 2

- `rules/explorer.md` asks the analyzer and the epic explorer for a level and gives no criterion; the main source.
- The review table of `rules/lead.md`: "2: schema, hooks, MCP; 3: security, concurrency, ledger".
- The `plan_add`, `analysis_brief` and `part_spawn` texts in `crates/headwork/src/ops/mcp.rs` name the scale, with no
  criterion.

The two rule files now point at the project's `CLAUDE.md`, in words that fit every project; the tool texts are unchanged,
and so are the reviews of other projects.
