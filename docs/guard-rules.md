# headwork guard rules: what is enforced and why

`[hooks] enforce_rules` in `machines/windows/headwork.toml` lists the guard rules that refuse a call. Every other rule runs in
shadow mode: it only logs a `would-deny` event (`headwork shadow-report --since 3d`). Each machine's file holds its own list.

A rule moves into the list once its shadow log has been quiet for two or three days, meaning no fire on legitimate
work. The reviews behind each step are [`history/shadow-review-2026-11-22.md`](history/shadow-review-2026-11-22.md) and
[`history/shadow-review-2026-11-27.md`](history/shadow-review-2026-11-27.md) (moved here from the retired code-home, then
from the user's claude-config).

## Backlog #193, checked 2026-11-30 (log since 2026-11-27 19:25Z)

| Rule | Fires | Status | Why |
|---|---|---|---|
| `worker-edit-outside` | 1 | enforced | The one fire was an exploration spawned as kind `task` with no `Writes:` line, writing its note to `S:/Code/notes/ideas`. Every project's explorers then got that folder through `extra_writable`; since code-home's retirement (2026-12-08) explorer notes stay in the headwork home and on the ticket, and the grant is gone. |
| `ask-push` | 49 | shadow | Most fires are true (a Close ask with no push, in a turn that a notification or another session started). But a push and an ask sent in the same batch can still be refused: three times on 11-28 and 11-29, the push was recorded 4 to 38 ms before the ask was refused. Enforce once that race is fixed. Then the migration note `2026-11-27-push-at-pre-tool-use` in headwork applies: run `headwork doctor`, and park and resume live sessions so they load the PreToolUse matcher. |
| `worker-git-outside` | 4 | shadow | Three fires were `git merge --ff-only origin/master` in the me-studio main checkout. me-studio's `scripts/ship.sh` tells workers to run exactly that when the release lock is busy, but the guard allows only `git pull --ff-only` there. Enforce once either side changes. |
| `review-unfinished` | 251 | shadow | Fires on reviewer leads that are waiting on their own background subagents. It comes last, once a review has run start to finish without a fire. |
