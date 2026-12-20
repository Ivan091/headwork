# 2026-12-20: `await_input`, a way out for a worker waiting on the user's free text

The user accepted on 2026-12-20 (#928) a worker MCP tool `await_input { prompt }`. It opens an ask of the new kind `input` with no options through `Store::open_ask`, fires `AskOpened` (the task is Needs you), shows the host's blocked state and notifies the user itself; the worker sends no PushNotification. An open ask of the session is way out 2 of `stop-unfinished`, so the stop passes with no deny. The user's next typed prompt supersedes the ask (`UserTypedPast`) and the task is `working` again; the worker calls the tool again at the end of every turn. `headwork answer` refuses an `input` ask: it is answered by typing in the worker's pane. This amends the "Risks taken" line of `2026-12-17-stop-gate-three-ways-out.md`: task 1475 (dictation) paid three refusals plus empty turns after every message, 18 denies in 8 minutes.

`asks.kind` had a CHECK constraint after all, so migration 0072 rebuilds `asks` with `input` allowed (the first migration in `REBUILDS` for it, since `tasks.fable_ask` refers to it).

Not a `chat` flag under which recent typing excuses the stop: that brings back `user_present`, the 31 hour quiet leak the 12-17 decision closed, for every flagged task, and nothing makes the wait loud. Not an open "type your text" option: it weakens `ask-changes-option` for every ask and still forces a modal dialog per chunk.

The 30-day check: `stop-unfinished` denies that follow a typed prompt in tasks that call `await_input`, read from `events` 30 days after the merge (baseline: task 1475, 18 in 8 minutes). The aim is 0; otherwise the tool is deleted.
