# 2026-12-02: PreCompact stores a `compact` recap, SubagentStop checks the model a subagent really ran

From the flow audit (backlog item #7, recommendation P3). The plugin now hooks `PreCompact` and `SubagentStop`.

`PreCompact` stores a recap of the new kind `compact` (migration 0044 widens the `recaps.kind` check): the facts of a
mechanical recap (state, branch, head, uncommitted files, pull requests, parts, jobs, open questions, the recent log), or
the orchestrator's mechanical recap, with the trigger (`auto` or `manual`) in its first line. A hook cannot ask the model
to write a recap of its own, so the facts come from the store. The `SessionStart` that follows a compaction (source
`compact`) already injected the rules again; it now also appends that recap under "Before the compaction", cut at a line
to stay within the 10,000-character limit and left out when fewer than 200 characters remain. `compact` is a kind of its
own rather than `mechanical` so that it never hides a recap the session wrote: `latest_recap`, `latest_session_recap` and
the ticket page pass over it, and park, resume and the respawn summary read only those.

`SubagentStop` reads the session's new usage, as `Stop` does, and checks the finished subagent against `subagent-opus`
with the model its transcript shows and its first prompt: an `Agent` call that named no model can still run Opus, taken
from the agent's definition or the session. The subagent is over, so the finding is always logged as `would-deny` with
`after: true` and never refused; `shadow-report` counts it under `subagent-opus`. A call that named Opus is logged at
`PreToolUse` and again here, so the count can double in shadow mode. The guard now matches Opus and Fable anywhere in a
model id, so Bedrock ids such as `us.anthropic.claude-opus-5-5` are caught at `PreToolUse` too.
