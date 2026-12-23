# A refused stop is context, and a resumed subagent counts as running (2026-12-23)

Item #963.

## The form of a refused stop

An enforced `Stop` deny exits 0 with `hookSpecificOutput.additionalContext` on Claude Code 2.1.163 or newer, which
continues the turn and shows "Stop hook says" instead of a hook error. An older Claude Code ignores the field and would
let the stop pass in silence, so it keeps exit 2, and so does an unknown version. Other events keep exit 2.

The version is read from the newest transcript line with a `version` field, in the tail headwork already reads. The hook
input carries no version, `claude --version` would start a process on every stop, and the `AI_AGENT` variable is
undocumented and may be inherited from an outer session. A transcript whose format changes gives "unknown", which is the
safe form.

## A resumed subagent

A `SendMessage` counts as a background start when it succeeded and the id it resumed (`resumedAgentId` of the response,
else `to`) is the key of an earlier background start of the session. The response's id covers a subagent addressed by
name. Not counted: a subagent that first ran in the foreground, whose id no start carries, and a message to another
session, which may never answer.

## Checked live

On 2026-12-23 an interactive `claude` 2.1.357 in a Zellij pane, with a test `Stop` hook printing this JSON, showed
"Stop hook says: headwork rule stop-unfinished: ..." and continued the turn. Its transcript named the version at both
stops, which is what the version check reads.
