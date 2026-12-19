# headwork shadow review, 2026-11-22

Is headwork's guard ready to enforce? This review reads the shadow log, sorts every recent would-deny into true and false positives, fixes the false ones, and says which rules can be enforced now.

`[hooks] enforce` stays off and `~/.headwork/config.toml` is unchanged. Turning enforcement on is your decision.

## In short

- **Global `enforce = true`: not yet.** Four gaps make it either toothless or harmful:
  - The PowerShell tool is still unguarded (audit G1).
  - Shell writes skip the edit rules (G2).
  - A hook error lets the call through (G9).
  - The guard sees your `Allow` answers only for `user_only` commands (`approvals-as-data`).

  `enforce = true` also turns on the tick's closing and worktree removal.
- **Partial enforcement through `[hooks] enforce_rules`: yes, for nine rules now** (table below).
  - None of them had a false positive in the shadow week.
  - None would refuse a step you had approved.
  - Each deny tells the session exactly how to comply.
- **I fixed three false positives**, in three pull requests:
  - #22: `git branch -a` counted as a write.
  - #23: `2>&1` broke command parsing.
  - #24: `stop-unfinished` fired while a lead was talking with you in its tab.

  Together they clear 29 of the 33 would-denies since the last guard fix. Of the other four, three are true positives and one depends on how you read `user-only` (see that rule).
- **`stop-unfinished` and `worker-git-outside`** can join the list after #22 and #24 are installed and two or three quiet shadow days confirm them.
- **Wait for `approvals-as-data`:** `worker-admin`, `worker-default-branch`, `worker-fable` and the orchestrator rules. Today, enforcing them would refuse steps you approved.

## What I ran

- `headwork doctor`: 23 ok, 1 warning, 0 problems. The warning is the informational `heavy_slots` key, which is not enforced. It reports shadow mode, the scheduled windowless tick and build 0.1.15.
- `headwork shadow-report`, over three windows:
  - **The whole log** (2026-11-14 to 2026-11-22): 9,183 events, 534 would-deny.
  - **Since 2026-11-21 08:00Z**, when the grants and helper worktrees landed: 75 would-deny.
  - **Since 2026-11-22 12:52Z**, when v0.1.11 installed PR #9: 33 would-deny. PR #9 stopped `stop-unfinished` firing while subagents still run, and fixed the lead's Close-ask push.

  The last window is what counts for readiness.
- I read the event store (read-only) to see each deny's full command and what started the turn: a prompt you typed, a message from another session, or a task notification.

## Would-denies by rule

The verdicts below are for the window since 12:52Z (33 events). Earlier counts are for context.

### `stop-unfinished`: 29, false positives, fixed in #24

- **What happened:**
  - 24 came from `me-studio-tiktok-walkthrough`, walking you through the TikTok app review in its own tab.
  - 1 came from `me-sim-car-training`.
  - In each one, you typed a question, the lead answered in plain text 4 to 26 seconds later, and the stop was flagged.

  Sample, 19:09:41Z, about 4 seconds after your prompt: "That's about 560 characters. If the box takes less, tell me the limit and I'll cut it to fit."
- **Why it is wrong:** `rules/lead.md` says you talk to the lead in its tab. A reply you read at once is not a silent stop.
- **The fix (#24):** a worker may stop with a plain reply when you typed into its pane within `[hooks] push_window_secs` (120 s). That is the same window `ask-push` already uses to presume you are at the screen.
  - A plain-text question is still refused, as `stop-plain-question`.
  - A long turn, a turn started by another session's message, and a turn started by a task notification still count as unfinished.
- **Effect:** 27 of the 29 would no longer fire. The two left fired 200 s after your last prompt, on turns another session's message started. The lead passed on an orchestrator message in plain text and stopped. That is arguably a true positive: it should have pushed or asked.
- **Before 12:52Z:** 17 more, all a lead or analysis task waiting on subagents. #9 fixed those.

### `worker-admin`: 2, one false positive (fixed in #23), one true

- **False:** 13:29Z, `headwork update --wait 15 2>&1 | tail -5` in `headwork-improper-close`. The headwork project has `install = true`, so a plain update is allowed. But the parser split the command at the `&` of `2>&1` and read `2>` as an extra argument, so it no longer looked like a plain update.
  - **The fix (#23):** the shell parser now drops redirections with their targets: `2>&1`, `>>log`, `&>/dev/null`, `<in`. This helps every argument-reading rule, not just this one.
- **True:** 13:47Z, `headwork tick` from the same worker. The tick is the orchestrator's: it closes tasks and removes worktrees.
- **Earlier:** an `Allow`-approved autoupdate setup, at 11:08Z. Enforcing would refuse it, because that approval is not stored as data.
- **Verdict:** wait for `approvals-as-data`.

### `worker-git-outside`: 1, false positive, fixed in #22

- **What happened:** 13:11Z, a read-only `git -C <main> branch -a`. `git branch` and `git tag` shared one flag table, so `-a` (annotate, for `tag`) made the branch listing a write. The same false positive also hit at 10:40Z and 12:01Z.
- **The fix (#22):** `-a` and `-s` count as writes only for `tag`. For `branch`, `-a` lists.
- **Earlier true positives:** a `reset --hard` of a main checkout that you approved in the pane, and an allowed night-results commit, before grants existed.
- **Verdict:** ready once #22 is installed, but its approved `reset --hard` argues for `approvals-as-data` first.

### `user-only`: 1, true by the config

- **What happened:** 17:41Z, `me-studio.exe publish --project me-sim runway`. Also 22:30Z the day before, `publish … plan`. Both are read-only listings.
- **Why it still counts:** the configured pattern `me-studio publish` covers every subcommand. The me-studio audit (G3) found that `plan` takes the release lock and can block the hourly release, so the deny is not idle.
- **Allow answers:** this is the one rule whose `Allow` answers are stored, so enforcing it never refuses a step you allowed.
- **Verdict:** ready. If the read-only views should stay free, me-studio could move them out from under `publish`, and the pattern would then name only the writing subcommands. That is a me-studio change, not a guard change.

### `ask-push`: 0 since 12:52Z

- **Before #9:** 17 since 11-21, mostly a lead's Close ask without a push first. #9 added the push to the lead's close step.
- **After #9:** none.
- **Verdict:** ready after a few more quiet days. Its deny costs one `PushNotification`.

### `worker-fable`: 0 since 12:52Z

- **Earlier:** 2, at 11-21 14:10Z and 11-22 08:13Z. They are true by the rules, but you had allowed Fable in prose, and Fable approval is not recorded (`fable_ask` is empty for every task).
- **Verdict:** wait for `approvals-as-data`. Its spawn flag would record the approval.

### `worker-default-branch`: 0 since 12:52Z

- **Earlier:** 1, at 08:50Z, the push of `master` to the new public repository from a scratchpad clone. You approved it in the pane.
- **Verdict:** wait for `approvals-as-data`. Otherwise enforcing would have refused it.

### Quiet rules

- **Orchestrator rules** (`orchestrator-edit`, `-git`, `-build`, `-delivery`): 50 would-denies in total, none since 11-19, when `orchestrator_repos` and `orchestrator_writable` landed.
- **`worker-edit-outside`:** 131 in total, none since 11-20. The last three, at 20:19-20:26Z, were a notes file that a `Writes:` grant now covers.
- **`stop-plain-question`:** 12 in total, none since 11-21.
- **Never fired:**
  - `worker-read-only`
  - `worker-push-repo`
  - `worker-global-skill`
  - `worker-long-job`
  - `ask-option-count`
  - `ask-changes-option`
  - `ask-recommended-first`
  - `ask-review-file`

## Readiness per rule

| Rule | Recent result | Ready? |
|---|---|---|
| `ask-option-count` | never fired | **now** |
| `ask-recommended-first` | never fired | **now** |
| `ask-changes-option` | never fired | **now** |
| `ask-review-file` | never fired | **now** |
| `worker-global-skill` | never fired | **now** |
| `worker-push-repo` | never fired | **now** |
| `worker-read-only` | never fired | **now** |
| `stop-plain-question` | quiet since 11-21; at most 3 blocks in a row, then the stop passes | **now** |
| `user-only` | true positives only; `Allow` answers already honoured | **now** |
| `ask-push` | quiet since #9 | after 2-3 more quiet days |
| `stop-unfinished` | 27 of 29 fixed by #24 | after #24 installs and 2-3 quiet days |
| `worker-git-outside` | its only recent false positive fixed by #22 | after #22 installs; ideally after `approvals-as-data` |
| `worker-edit-outside` | quiet since grants | ready, but cosmetic until G2 (shell writes) |
| `worker-long-job` | never fired | ready; low stakes |
| `worker-admin` | 1 true, 1 fixed; earlier hit was approved | after `approvals-as-data` |
| `worker-default-branch` | only hit was approved | after `approvals-as-data` |
| `worker-fable` | hits were prose-approved | after `approvals-as-data` |
| orchestrator rules | quiet since 11-19 | after `approvals-as-data`; the orchestrator is your main channel, so a wrong deny costs most there |

## Recommendation: partial, not full

Enforce per rule now, and keep global `enforce = false`.

- **Partial is safe today.** The nine rules marked "now" have had no false positive in the shadow week. A deny from any of them is cheap: fix the ask's options, send the file first, or ask `Allow`. The two `stop-*` rules let a session stop after three blocks in a row, so they can never trap one.
- **Full is not safe today:**
  - PowerShell is unguarded (G1), so enforcement has an open side door.
  - Shell writes bypass the edit rules (G2), so `worker-edit-outside` stops only polite edits.
  - A hook error fails open (G9), so a lock timeout or a newer config key turns the whole guard off silently.
  - Without `approvals-as-data`, the admin, default-branch and Fable rules would refuse steps you approved. The audits saw that on 11-22.
  - `enforce = true` also lets the tick close tasks and remove worktrees on its own. That has its own readiness question, now that the process-identity fixes (#13) are in.
- **This settles the conflict in the 11-22 audit.** headwork's report said to enforce seven rules now, including `worker-admin`, `worker-default-branch` and `worker-fable`. The harness report said those would refuse approved steps. The data agrees with the harness report: each of those rules' recent hits was an approved or prose-approved step. So the list below leaves them out until `approvals-as-data`.

The line to add under `[hooks]` in `~/.headwork/config.toml`, when you decide to:

```toml
enforce_rules = ["ask-option-count", "ask-recommended-first", "ask-changes-option", "ask-review-file", "worker-global-skill", "worker-push-repo", "worker-read-only", "stop-plain-question", "user-only"]
```

Next steps, in order:

1. #22, #23 and #24 are merged (2026-11-22, gates green). `headwork update` installs them with their release.
2. After two or three quiet days, add `ask-push`, `stop-unfinished` and `worker-git-outside`. Check with `headwork shadow-report --since <install time>`.
3. Build `approvals-as-data`, then add `worker-admin`, `worker-default-branch`, `worker-fable` and the orchestrator rules.
4. Build `guard-powershell-and-parser` (G1), `guard-shell-writes` (G2) and `identity-and-fail-closed` (G9). After those, global `enforce = true` becomes a real option.

## Coverage note (W2 `shadow-coverage`)

The to-do item asked for one me-sim scene task and one me-studio task to run through headwork in shadow. Both projects are well covered now:

- me-sim: `me-sim-las-vegas-shorts`, `me-sim-car-training` and `me-sim-full-analysis`.
- me-studio: `me-studio-race-reel-overdue`, `me-studio-tiktok-walkthrough` and `me-studio-audit-w1`.

Their would-denies are all in the classification above, so no extra trial run is needed.

## Pull requests

- https://github.com/Ivan091/headwork/pull/22: `fix(guard)`, count `git branch -a` as a listing.
- https://github.com/Ivan091/headwork/pull/23: `fix(guard)`, drop shell redirections and their targets from command words.
- https://github.com/Ivan091/headwork/pull/24: `fix(guard)`, let a worker answer the user who just typed without a `stop-unfinished` deny.
