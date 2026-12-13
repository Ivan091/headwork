# 2026-12-13: The proposals tool, its events and its hook (epic #729, child 2)

The `proposals` MCP tool, the `Proposals` ask and the hook that reads its reply are wired on top of `core::proposals`
(`docs/decisions/2026-12-13-proposals-core.md`). No rule tells an agent to use it yet; child 3 switches the rules.
The idea is Lucas Meijer's lplan skill, written here in our own words.

## Choices

- **Events, no migration.** `proposals-round` and `proposals-decided`; the reading is stored with its reply and recomputed
  from the stored round, so the pure reader stays the only reader and a change to the grammar reads old replies anew.
- **Owner.** A task owns its rounds from the newest `analyze` move that linked it, else from its start. The desk has no task,
  so its rounds belong to its session; it gets the file but no item output.
- **`proposals-unstored` is enforced.** An ask headed `Proposals` is refused unless a stored round waits for it (no round yet,
  or the newest one already has a reply). Nothing uses the header yet, so refusing a bare ask costs nothing, and it keeps a
  reading from ever attaching to a round the user did not see. It is checked before the other ask rules.
- **Refused while unanswered.** A second `proposals` call before the reply is refused, so numbers and carried proposals stay
  unambiguous. A user who dismisses the ask without answering leaves the round unanswered; the agent asks it again.
- **Park and Drop.** A typed `park` or `drop` on an analyzer under analysis is logged as `analysis-picked`; `implement` clears
  an earlier pick and needs none, since Go is the default.
- **Open proposals at the finish.** `analysis_finish` is refused while the newest round has open proposals, unless the reading
  had `go`, the outcome is a Park or a Drop, or each open one is passed in `questions` as `Proposal N: ...`.
- **`## Decisions` only for a plain item's spawn.** Read from the plan output's `meta.decisions`, so it is what the analysis
  recorded and not a second reading of the events.
- **`explore-questions-unasked`** counts any answered ask already, so a `Proposals` round the user answered satisfies it
  without a change.
- **Tool list budget.** The planning roles' `tools/list` byte budgets rose by about 500 and 900 bytes for the new tool
  (`mcp_tool_list_of_the_planning_roles_stays_within_its_byte_budget`).
