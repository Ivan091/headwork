# 2026-12-02: Behavioural evals run headless over stream-json and grade events plus tool calls

The audit of 2026-12-02 (backlog item 7, recommendation P2) asked for about 20 scripted scenarios run with
`claude -p --output-format json` and graded on the end state from the event log. Plain `-p` leaves
`AskUserQuestion` out of the session's tools, so the ask, Allow, Close and forged-answer scenarios could not happen
at all. The runner therefore uses `--input-format stream-json --output-format stream-json --permission-prompt-tool
stdio`, the protocol the Agent SDK uses, and answers each `AskUserQuestion` from the scenario's script with the
`answers` map the dialog returns, so the PostToolUse hook sees the same response a user's tap gives.

The event log records only some tools (`AskUserQuestion`, `PushNotification`, `SendUserFile`, `SendMessage`, and
denials of the rest), so a check can also match the session's own `tool_use` blocks from the stream (`tool:Bash`,
`tool:Agent`, MCP tools) and its last text. The store events stay the main end state: denials by rule id, Allow
grants, reports, transitions, refused closes.

Each run gets its own `HEADWORK_HOME` and repository, loads the working tree's `plugin/` and `rules/`, and leaves out
the user's settings, plugins and MCP servers (`--setting-sources project`, `--strict-mcp-config`), so a result
depends on the rule text and the model, not on the machine. Evals cost tokens and vary run to run, so they stay out
of `scripts/check.sh` and CI, which only parse them (`headwork eval check`).
