# 2026-12-01: ask-push waits up to `push_settle_ms` for a push of the same batch

The `PreToolUse` record of a push (`docs/decisions/2026-11-27-ask-push-window.md`) still lost the race four times
between 11-27 and 11-29 (events 24529, 29183, 31341, 38742): Claude Code runs the `PreToolUse` hooks of one tool batch
at once, so the ask's hook read the store 4 to 59 ms before the push's hook committed its `tool-pre` row, and once the
push was recorded after the verdict. Ordering the hooks is not ours to change, and the transcript need not hold the
batch yet when the hook runs.

So an ask that finds no push looks again every 50 ms for up to `[hooks] push_settle_ms` (default 2000, `0` off, at most
5000 so the hook ends well inside the plugin's 15 s `PreToolUse` timeout) before `ask-push` refuses it. An ask that has
its push, needs none (the user prompted within `push_window_secs`, push mode `none`) or is batched for the morning does
not wait; only a refusal costs the wait. The window is about thirty times the largest gap seen, so a loaded machine
starting the push's hook process late still makes it. A machine that keeps `ask-push` in shadow mode does not wait at
all: a would-deny row is not worth two seconds on every unpushed ask, so its shadow log can still show the race.

A push listed after the ask in the same batch also counts. Whether Claude Code then runs it before the user answers is
not known; the rules say to push first, and this rule only checks that a push came with the ask.

With the race gone, `ask-push` can join `[hooks] enforce_rules` in the shared config (claude-config
`docs/headwork-guard-rules.md`), after the release with this change is installed; sessions then need the
`PushNotification` `PreToolUse` matcher of migration note `2026-11-27-push-at-pre-tool-use`.
