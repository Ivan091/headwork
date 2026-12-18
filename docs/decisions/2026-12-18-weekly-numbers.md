# 2026-12-18: `headwork numbers` counts touches from prompt and transition events, and reads two Opus shares

Item #843. A touch is a typed prompt (a `prompt` event with no notification, cross-session, neutral or PR-comment flag,
the session's first prompt left out) or a manual `force-close`, `drop`, `begin-closing`, `resume` or `retry-launch` by the
user, the desk or the console, up to the item's last merge; answered asks are not touches. Weeks are ISO weeks in UTC. The
spend figures price the stored usage rows, so the command reads new transcripts first like `headwork usage` (`--no-read`
skips it). The weekly ticket output is `headwork numbers --record <ITEM>`, one note per week and machine; no schedule is
added, because the tick stages are frozen for version 1.

The Opus share is printed twice. Role `worker` is what #847's 91% was read on, but no session has had that role since
2026-12-09 (items run as `lead` and `part`), so `task_subagent_opus_pct` adds those two roles; #847 should read that one.
`docs/numbers.md` has the definitions, the sources and the history's gaps.
