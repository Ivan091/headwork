# 2026-12-09: the MCP tool surface after the orchestrator, and the review tools stay split

Backlog #463 (MCP epic #456, M7), after the orchestrator session was removed (#383, PR #340). Measured with
`mcp_tool_list_stays_within_its_byte_budget` (`crates/headwork/tests/hooks.rs`) and
`mcp_tool_list_of_the_planning_roles_stays_within_its_byte_budget` (`crates/headwork/tests/epic.rs`): the `tools/list`
result's `tools` array as JSON, in bytes.

| Role | Tools | Bytes | Budget |
|---|---|---|---|
| plain worker | 19 | 7,623 | 7,700 |
| worker under review | 21 | 8,714 | 9,150 |
| reviewer part | 24 | 10,433 | 11,000 |
| lead | 25 | 13,720 | 14,450 |
| explorer | 25 | 13,720 | 14,450 |
| analyzer | 24 | 12,792 | 13,450 |
| epic explorer | 31 | 17,870 | 18,800 |

The budgets are the measured size plus about 5%, except the plain worker, which keeps its M3 budget of 7,700: the orchestrator
removal took out orchestrator-only tools, which no worker listed, so its size did not move and 5% would only loosen it.

## Decision: keep the `review_*` tools

The reviewer part's five tools (`review_next`, `review_node_done`, `review_deliver`, `review_verdict`, `review_finish`) are not
called in one fixed order. `review_next` and `review_node_done` repeat for every node and round, `review_verdict` comes only after
the implementing lead's `review_resolve`, `review_deliver` and `review_verdict` repeat per fix round, and `review_finish` is
refused while anything is open (`docs/review-flows.md`, `rules/reviewer.md`). Merging them would give one tool
with a mode argument and a union schema, trading five short descriptions for one longer one. No role is over its share: a reviewer
part lists 10.4 KB, below a lead's 13.7 KB, and a plain worker and a worker under review see none of the reviewer tools. Nothing
changes in the tools, the reviewer rules or the flows.

Linked from `2026-12-03-mcp-stays.md`.
