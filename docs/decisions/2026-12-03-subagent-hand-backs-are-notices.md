# 2026-12-03: a subagent's hand-back is a notice, not a new turn

The 520 would-denies of `review-unfinished` in 14 days were false: a reviewer lead that started its node subagents in the
background stops while it waits, and the rule did not see the background work. Claude hands a finished subagent's report
back as a prompt that starts `Another Claude session sent a message:` and an `<agent-message from="...">` block, not as
a `<task-notification>`, and sends a bare `<system-reminder>` prompt on a summary. The `UserPromptSubmit` hook took both
for the user's words: each began a new turn, so the background starts of the earlier turn were forgotten and
`waiting_background` was false.

The hook now marks both as notices (`data.notification = true`). A hand-back or a task notice carries the subagent's id
(`data.agent`), and a bare reminder is `data.neutral`. `turn_so_far` counts finished background work as the distinct ids
among the notices of the turn and skips neutral ones, so a subagent that reports twice (hand-back and task notice) closes
one start. This also stops `stop-unfinished` and `ask-push` misreading those prompts. The rule's own logic is unchanged.
