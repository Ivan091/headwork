# headwork shadow review, 2026-11-27

This review covers five guard rules that only log: `review-unfinished`, `ask-push`, `stop-unfinished`, `worker-edit-outside` and `worker-git-outside`. For each one it asks whether the would-denies of the last seven days were real, and whether to enforce the rule, fix it or relax it. The previous review is `notes/shadow-review-2026-11-22.md`.

No code or config was changed. `[hooks] enforce_rules` still lists only the nine rules the 11-22 review approved.

## In short

| Rule | Would-deny | True | False / noise | Since its last fix | Verdict |
|---|---|---|---|---|---|
| `review-unfinished` | 170 | 0 | 170 | (no fix yet) | **fix**, then shadow again |
| `ask-push` | 60 | 29 | 31 (5 races, 14 stale pushes, 12 repeats) | 41 since #9 | **fix** the window and the race, then enforce |
| `stop-unfinished` | 47 | 1 (borderline) | 46 | 1 since #24 | **enforce**, ideally with a longer presence window first |
| `worker-edit-outside` | 49 | 1 | 48 (45 own unregistered worktrees, 3 pre-grant) | 46 since the grants | **fix** (record self-made worktrees), then enforce |
| `worker-git-outside` | 24 | 6 | 18 (11 pre-grant, 4 read-only `git branch`, 3 own worktrees) | 7 since #22/#23: 4 true, 3 own worktree | **fix** together with edit-outside, then enforce |

- **Enforce now:** `stop-unfinished` only. It has fired once in five days, a borderline true positive, and a session can never be trapped by it because the stop passes after three blocks.
- **Main fix:** a worktree the worker creates itself has to count as its own. This one gap accounts for every recent false positive of both `*-outside` rules.
- **`review-unfinished` is wrong by design.** Every one of its 170 fires was a reviewer lead waiting on its own background node subagents.

Method: store events `would-deny` from 2026-11-20 08:01Z to 2026-11-27, read only, each one read together with its session's prompts, tool calls and review events. Release install times come from `update-installed` events. `headwork shadow-report --since 7d` gives the same counts. The one exception is `worker-git-outside`: two of its events fall just before the report's window, so it shows 22 there.

## `review-unfinished`: 170 events, all false

- **Spread:** 31 reviewer tasks, 2026-11-23 to 11-26. The biggest are `headwork-gate-in-rust-review` with 37 events in 45 minutes, and four more tasks with 10 or more each.
- **166 events:** the lead had started its verify or re-check node subagents in the background and said it was waiting for their notices. Examples:
  - 11-25 16:37: "Six verify nodes (items 272-277) are running. About 30 more findings are queued behind them".
  - 11-24 22:41: "The re-check subagent is running."
- **4 events:** the lead held one batched `review_verdict` until the other re-check groups were back.
- **0 events** stopped with work it could do now. None came while asking the user or after the review finished, because those states return false.
- **Why it misfires:**
  - `crates/core/src/guard/stop.rs:75` denies on `reviewer_busy && !asked`. It never consults `waiting_background`, the fact that already excuses `stop-unfinished`.
  - `reviewer_busy` (`crates/headwork/src/ops/review_loop.rs:916-940`) counts as busy in two cases:
    - any ready node in `Running`, including nodes queued behind the `[reviews] parallel` cap while every slot is taken;
    - always in `Rechecking`.
  - So a lead that correctly waits is flagged every time it ends a turn.
- **Fix:**
  1. Skip the deny when `waiting_background` is set.
  2. Make `Running` busy only when a node is ready and a parallel slot is free.
  3. Make `Rechecking` busy only when no re-check is outstanding. The skip in step 1 covers most of this.
  4. Add a guard test for a busy reviewer with `waiting_background: true`, which must be allowed.
- **Verdict:** fix, then a few quiet shadow days. Enforcing it as it stands would cost each waiting reviewer three refused stops per wait, the `MAX_BLOCKS` cap.

## `ask-push`: 60 events, 29 true

The 11-22 review read this rule as quiet after #9, installed 11-22 12:52Z. It was not: 41 of the 60 events came after #9, in 23 sessions. #9 changed only the wording of the lead's close step.

| Bucket | Count | Real? |
|---|---|---|
| Push earlier in the same turn but more than 120 s before the ask (132 s to hours) | 14 | mostly false: the phone was told |
| Repeats of an ask denied in the same session within 120 s (one ask, 7 times in 2 min) | 12 | noise |
| Push and ask sent in parallel: the push is recorded in PostToolUse, the ask judged in PreToolUse 10 ms earlier | 5 | false |
| User last typed more than 120 s ago, no push in the turn (mostly a lead's "Delivered... Close?" ask) | 9 | true |
| Turn started by another session's message or a notification, no push | 11 | true |
| Orchestrator asks without a push (`rules/orchestrator.md:36` requires one) | 9 | true |

- **Pattern:** the true positives cluster around the lead's Close ask after a review part's message or a merge. That is exactly when the user has walked away.
- **Fix** (`crates/headwork/src/ops/hook.rs:931-950`, `store/hooks.rs:204`):
  1. Accept a push recorded in the same tool batch, either by recording `PushNotification` at PreToolUse or with a grace of about 2 s.
  2. Accept a push sent since the turn's starting prompt and no more than about 600 s ago, instead of a fixed 120 s.
  3. Do not count an identical re-ask within 120 s of its deny as a new event. This only cleans the log.
- **Verdict:** fix, then enforce. After the fix only the 29 true events would remain, and each costs one `PushNotification`.

## `stop-unfinished`: 47 events, 1 since #24

- **#24 install time:** 11-22 19:48Z (v0.1 release with merge a940878). Before it the rule fired 46 times, after it once.
- **Before #24:**
  - 14 events: leads and analysis tasks waiting on subagents, all before #9 (12:52Z), which fixed them.
  - About 29 events: `me-studio-tiktok-walkthrough` and `me-sim-car-training` replying in their tab to a question the user had just typed.
    - Replaying #24's logic over them, 27 would pass.
    - The 2 that still fire (8947, 8998) came from turns that another session's message started during a live chat, 199 s and 204 s after the user typed. That is outside the 120 s window.
- **After #24:** 1 event, 11-25 08:07. A background Bash notification started the turn, and the user had typed 817 s before. The worker answered "Nothing started..." and stopped without a report or an ask. This is a borderline true positive.
- **Optional fix:** count the user as present for longer than 120 s (a separate key, around 300-600 s) or during a chat that is still going. That would clear 8947 and 8998.
- **Verdict:** enforce. It has been quiet for five days, and the presence fix is a refinement, not a blocker.

## `worker-edit-outside`: 49 events, 1 true

- **45 false:** all from one task, `me-studio-dashboard-publish-button`, on 11-26. It is a main-only lead.
  - It made two worktrees itself, `me-studio-dashboard-publish-button` and `me-studio-publish-all-and-approvals` (PR #113, merged), and edited only them.
  - It never called `worktree_add`, so neither has a `worktrees` row. `hook.rs:640-645` makes only recorded helper worktrees writable, and `crates/core/src/guard/mod.rs:335` denies the rest.
  - Nobody else writes there, so denying them protects nothing.
- **3 false, already fixed:** the friction audit's notes file on 11-20, before `brief_writable` and `Writes:` grants existed (6de0d2a, 11-21).
- **1 true:** `me-studio-switch-on-options` edited `%APPDATA%\me-studio\studio.toml` on 11-22. That is app config with no grant. Whether the user approved it in the pane cannot be read from the store.
- **Fix:** either of these.
  - The `PostToolUse` hook records a worktree the worker creates with `git worktree add` (or the project's `worktree_new`) as one of its helper rows.
  - Or keep refusing, and name the `worktree_add` tool in the deny reason so the worker switches to it. Leads, main-only ones included, should be told the tool exists.
- **Verdict:** fix, then enforce. Without the fix that one task alone would have been refused 45 times. The rule still stops only edit tools until shell writes are guarded (audit G2).

## `worker-git-outside`: 24 events, 6 true

- **11 false, before the grants:** car-training's handoff and night-results commits, and the friction audit's notes commits, on 11-20 and 11-21. `extra_writable` and `Writes:` now cover them.
- **4 false, read-only `git branch`:** `-a` and `--contains`, up to 11-22 13:11Z. #22 and #23 fixed these, and `headwork rule test` on 0.1.83 now allows them. There have been no read-only misfires since.
- **3 false, own unregistered worktrees:** the same cause as above.
  - `git checkout` and `git mv` in `me-studio-publish-all-and-approvals`.
  - `git checkout` in `me-sim/wt-timing-probe`, which `me-sim-build-speed-explore` made itself.
- **6 true, writes into a main checkout:** all benign, but real.
  - `git add notes` was wider than the grant.
  - `reset --hard origin/master` in the headwork main checkout.
  - `merge --ff-only` in `~/.claude`.
  - `tag` and `rebase` in the me-sim main checkout.
  - Two `git worktree add` runs from the me-sim main checkout.
- **Fix:**
  - Treat registered helper worktrees, plus self-made ones once they are recorded as above, as the task's own folder for git.
  - Decide whether `git worktree add` and `prune` from a main checkout are allowed. They create a sibling folder and change no branch. Allowing them with the recording above would be consistent.
- **Verdict:** fix together with `worker-edit-outside`, then enforce. Keep refusing `reset`, `rebase`, `tag`, `merge` and wide `add` in a main checkout. The 11-22 caveat stands: an approved `reset --hard` is refused until approvals are stored as data.

## The line to add, when you decide

Now, `stop-unfinished` only:

```toml
enforce_rules = ["ask-option-count", "ask-recommended-first", "ask-changes-option", "ask-review-file", "worker-global-skill",
  "worker-push-repo", "worker-read-only", "stop-plain-question", "user-only", "stop-unfinished"]
```

After the fixes above have merged and run in shadow for two or three quiet days, add `ask-push`, `worker-edit-outside` and `worker-git-outside`. Add `review-unfinished` last, once a review has run start to finish without a fire.

## Backlog items this suggests

- `review-unfinished`: excuse background waits, and count only free-slot ready nodes and outstanding re-checks.
- `ask-push`: accept a push in the same batch or since the turn's prompt, with a window of about 600 s.
- `worker-*-outside`: record worktrees a worker creates as its helpers, or point the deny at `worktree_add`.
- `stop-unfinished`: optionally, a longer user-presence window during a live chat.
