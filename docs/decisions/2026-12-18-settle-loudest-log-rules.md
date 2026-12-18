# 2026-12-18: settle the three loudest log-only rules

Backlog item #836. Evidence: `headwork shadow-report` and the `events` table, read 2026-12-18.

## Decision

- `stop-wait-unwatched`: nothing to decide. #813 retired it on 2026-12-17 and folded it into `stop-unfinished`. It looked loud only because `shadow-report` sums a 15-day window. `shadow-report` now marks `stop-wait-unwatched`, `merge-auto-deletes` and `ask-recommended-first` as `[retired]` and lists them last.
- `ask-push` becomes `Enforce`, the desk included, so its `push_settle_ms` wait applies. All 90 would-denies since 2026-12-11 were real breaches (no push, or a push more than 8 minutes earlier in another turn); none was the old same-batch race. The rate was rising (27 on 2026-12-17). The refusal now says `PushNotification` may be deferred and loads with ToolSearch `select:PushNotification`.
- `review-unfinished` becomes `Enforce` in the same change, with no shadow week. Its logic is right; its facts were broken: `Notice::of` did not recognise an unprefixed `<agent-message from="...">` subagent hand-back, so 0 of 130 background `Agent` starts since 2026-12-17 were ended by a notice. `background_live` then stayed true for 24 h, which blinded this rule, let `stop-unfinished` pass silently, and made each hand-back count as a user prompt (resetting the turn for `ask-push`).

## Notice parser

After any leading `<system-reminder>` blocks, a prompt that begins with `<agent-message` or `<task-notification` is a notice, with or without the `Another Claude session sent a message:` prefix. Every `<agent-message from>` and every final `<task-notification>` id goes into `ended`. A prompt starting with `<` that is still no notice stores its first 120 characters as `head` on the `prompt` event.

## Watch after the release

A background `Agent` start ending in `events`, and `review-unfinished` and `ask-push` denies in the guard log. `stop-unfinished` refuses more stops now; `MAX_BLOCKS` (3) caps the cost.

No migration note: nothing a pull does not carry changes.
